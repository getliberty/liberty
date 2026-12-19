//! Seeds each dataset with `docs` generated documents (`docgen`), records
//! the seed as one sequenced transaction (`SEED_TXN`, seq 1), so every
//! later revision chain starts at a sequenced revision, and settles the
//! database before anything is measured.

use anyhow::{Context, Result};
use sqlx::{AssertSqlSafe, PgPool};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::task::JoinSet;

use super::docgen::{SEED_AT, SEED_TXN, doc_id, doc_type, seed_doc};
use crate::layout::Layout;

/// Rows per `INSERT … SELECT FROM unnest(…)`.
const BATCH: u64 = 2_000;

/// Inserts documents `0..docs` into every dataset, in parallel batches on
/// `pool`, then the seed transaction rows, then settles the database
/// (`settle`), so no seeding work lands inside a measured window.
pub(crate) async fn seed(pool: &PgPool, layout: Layout, datasets: &[i32], docs: u64) -> Result<()> {
    let at = OffsetDateTime::parse(SEED_AT, &Rfc3339)?;
    let mut tasks = JoinSet::new();
    for &ds in datasets {
        let mut start = 0;
        while start < docs {
            let end = (start + BATCH).min(docs);
            let pool = pool.clone();
            tasks.spawn(async move { insert_batch(&pool, layout, ds, start, end, at).await });
            start = end;
            while tasks.len() >= 8 {
                join_next(&mut tasks).await?;
            }
        }
    }
    while !tasks.is_empty() {
        join_next(&mut tasks).await?;
    }
    for &ds in datasets {
        record_seed_txn(pool, ds, at).await?;
    }
    settle(pool).await
}

/// `VACUUM (FREEZE, ANALYZE)` (hint bits set, visibility map and freeze
/// done, statistics fresh: no autovacuum or anti-wraparound pass on the
/// seed during the run), then `CHECKPOINT` (the seed's dirty pages and its
/// WAL are flushed now, not by a timed checkpoint inside the window).
async fn settle(pool: &PgPool) -> Result<()> {
    sqlx::query("VACUUM (FREEZE, ANALYZE)")
        .execute(pool)
        .await
        .context("VACUUM (FREEZE, ANALYZE) after seeding")?;
    sqlx::query("CHECKPOINT")
        .execute(pool)
        .await
        .context("CHECKPOINT after seeding")?;
    Ok(())
}

async fn join_next(tasks: &mut JoinSet<Result<()>>) -> Result<()> {
    match tasks.join_next().await {
        Some(joined) => joined.context("seed task panicked")?,
        None => Ok(()),
    }
}

async fn insert_batch(
    pool: &PgPool,
    layout: Layout,
    ds: i32,
    start: u64,
    end: u64,
    at: OffsetDateTime,
) -> Result<()> {
    let (ids, types, bodies, shadows) = tokio::task::spawn_blocking(move || -> Result<_> {
        let len = usize::try_from(end - start)?;
        let (mut ids, mut types, mut bodies, mut shadows) = (
            Vec::with_capacity(len),
            Vec::with_capacity(len),
            Vec::with_capacity(len),
            Vec::with_capacity(len),
        );
        for n in start..end {
            let doc = seed_doc(n)?;
            ids.push(doc_id(n));
            types.push(doc_type(n).to_owned());
            bodies.push(doc.to_json_string());
            shadows.push(layout.shadow_text(&doc));
        }
        Ok((ids, types, bodies, shadows))
    })
    .await??;
    let (body, idx_col, idx_val) = match layout {
        Layout::LJson => ("u.body::json", "", ""),
        Layout::LText => ("u.body", "", ""),
        Layout::LTextShadow => ("u.body", ", idx", ", u.idx::jsonb"),
    };
    // The column lists above are constants of this match: no input reaches the text.
    let sql = format!(
        "INSERT INTO documents (dataset_id, id, type, rev, created_at, updated_at, body{idx_col})
         SELECT $1, u.id, u.type, $5, $6, $6, {body}{idx_val}
           FROM unnest($2::text[], $3::text[], $4::text[], $7::text[]) AS u(id, type, body, idx)"
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(ds)
        .bind(&ids)
        .bind(&types)
        .bind(&bodies)
        .bind(SEED_TXN)
        .bind(at)
        .bind(&shadows)
        .execute(pool)
        .await
        .with_context(|| format!("seeding documents {start}..{end} of dataset {ds}"))?;
    Ok(())
}

async fn record_seed_txn(pool: &PgPool, ds: i32, at: OffsetDateTime) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         VALUES ($1, $2, $3, pg_current_wal_insert_lsn(), '{}', '{}')",
    )
    .bind(ds)
    .bind(SEED_TXN)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         VALUES ($1, $2, $3, 'write-path-bench', '[]', '{}')",
    )
    .bind(ds)
    .bind(SEED_TXN)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO txn_seq (dataset_id, seq, txn_id) VALUES ($1, 1, $2)")
        .bind(ds)
        .bind(SEED_TXN)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
