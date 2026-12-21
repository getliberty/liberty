//! SQL reads and locked writes for the periodic document snapshot builder
//! (`public.history_snapshots`, `public.history_retention.snapshot_scanned_seq`).
//!
//! Writes run in a short transaction acquiring advisory locks in the
//! global order (`crate::locks`: `dataset_lock_class` shared → `live_datasets` check →
//! `seq_lock_class` shared), serialising cleanly against `prune_retention`
//! (`seq` exclusive) and `purge_dataset_rows` (`dataset` exclusive → `seq`
//! exclusive) without holding locks during mendoza replay (human review:
//! concurrency and lock order).

use std::num::NonZeroU32;

use sqlx::{Acquire as _, Postgres, Transaction};

use crate::error::StoreError;
use crate::history::lock_live_dataset;
use crate::locks::LockMode;
use crate::pool::TrackedPool;

/// One sequenced write of a document with its `apply` patch.
pub(super) struct DocWrite {
    pub(super) seq: i64,
    pub(super) txn_id: String,
    pub(super) prev_rev: String,
    pub(super) apply_json: String,
}

/// One newly computed snapshot to persist in `public.history_snapshots`.
pub(super) struct NewSnapshot {
    pub(super) doc_id: String,
    pub(super) seq: i64,
    pub(super) txn_id: String,
    pub(super) body: String,
}

/// One scanned transaction from `scan_docs.sql`.
pub(super) struct ScannedTxn {
    pub(super) seq: i64,
    pub(super) doc_ids: Vec<String>,
}

/// All live dataset ids (`public.live_datasets`, never `public.datasets`).
pub(super) async fn live_datasets(pool: &TrackedPool) -> Result<Vec<i32>, StoreError> {
    let rows = sqlx::query_scalar!(
        r#"SELECT dataset_id AS "dataset_id!" FROM public.live_datasets ORDER BY dataset_id"#
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Next bounded batch of sequenced transactions after `scanned_seq`.
pub(super) async fn scan_docs(
    pool: &TrackedPool,
    ds: i32,
    scanned_seq: i64,
    limit: i64,
) -> Result<Vec<ScannedTxn>, StoreError> {
    let rows = sqlx::query_file!(
        "src/history/snapshots/scan_docs.sql",
        ds,
        scanned_seq,
        limit
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| ScannedTxn {
            seq: r.seq,
            doc_ids: r.doc_ids,
        })
        .collect())
}

/// Sequenced writes of `raw_id` (published base `base`) strictly after `after_seq`.
pub(super) async fn fetch_doc_writes(
    pool: &TrackedPool,
    ds: i32,
    base: &str,
    raw_id: &str,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<DocWrite>, StoreError> {
    let rows = sqlx::query_file!(
        "src/history/snapshots/doc_writes.sql",
        ds,
        base,
        raw_id,
        after_seq,
        limit
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| DocWrite {
            seq: r.seq,
            txn_id: r.txn_id,
            prev_rev: r.prev_rev,
            apply_json: r.apply,
        })
        .collect())
}

/// The documents of `ids` a snapshot is due for: `every` or more writes
/// since their latest one. One statement for the whole batch.
pub(super) async fn due_documents(
    pool: &TrackedPool,
    ds: i32,
    ids: &[String],
    every: NonZeroU32,
) -> Result<Vec<String>, StoreError> {
    Ok(sqlx::query_file_scalar!(
        "src/history/snapshots/due_documents.sql",
        ds,
        ids,
        i64::from(every.get())
    )
    .fetch_all(pool)
    .await?)
}

/// Latest existing snapshot `(seq, body)` for `(ds, raw_id)`, if any.
pub(super) async fn latest_snapshot(
    pool: &TrackedPool,
    ds: i32,
    raw_id: &str,
) -> Result<Option<(i64, String)>, StoreError> {
    let row = sqlx::query!(
        "SELECT seq, body FROM public.history_snapshots
          WHERE dataset_id = $1 AND doc_id = $2
          ORDER BY seq DESC
          LIMIT 1",
        ds,
        raw_id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| (r.seq, r.body)))
}

/// Current `snapshot_scanned_seq` watermark for dataset `ds` (default 0).
pub(super) async fn current_scanned_seq(pool: &TrackedPool, ds: i32) -> Result<i64, StoreError> {
    let seq = sqlx::query_scalar!(
        r#"SELECT coalesce(
             (SELECT snapshot_scanned_seq FROM public.history_retention WHERE dataset_id = $1),
             0
           ) AS "seq!""#,
        ds
    )
    .fetch_one(pool)
    .await?;
    Ok(seq)
}

/// Persists `snaps` and optionally advances `snapshot_scanned_seq` inside one
/// short transaction taking `dataset_lock_class` (shared) → `live_datasets`
/// check → `seq_lock_class` (shared). Skips cleanly if the dataset was deleted.
pub(super) async fn persist_batch(
    pool: &TrackedPool,
    ds: i32,
    snaps: &[NewSnapshot],
    advance_to: Option<i64>,
) -> Result<u64, StoreError> {
    if snaps.is_empty() && advance_to.is_none() {
        return Ok(0);
    }
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    if !lock_live_dataset(&mut tx, ds, "history_snapshots", LockMode::Shared).await? {
        tx.commit().await?;
        return Ok(0);
    }
    let inserted = insert_snapshots_tx(&mut tx, ds, snaps).await?;
    if let Some(seq) = advance_to {
        advance_scanned_seq_tx(&mut tx, ds, seq).await?;
    }
    tx.commit().await?;
    Ok(inserted)
}

async fn insert_snapshots_tx(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    snaps: &[NewSnapshot],
) -> Result<u64, StoreError> {
    if snaps.is_empty() {
        return Ok(0);
    }
    let doc_ids: Vec<String> = snaps.iter().map(|s| s.doc_id.clone()).collect();
    let seqs: Vec<i64> = snaps.iter().map(|s| s.seq).collect();
    let txns: Vec<String> = snaps.iter().map(|s| s.txn_id.clone()).collect();
    let bodies: Vec<String> = snaps.iter().map(|s| s.body.clone()).collect();
    let result = sqlx::query!(
        "INSERT INTO public.history_snapshots (dataset_id, doc_id, seq, txn_id, body)
         SELECT $1, d, s, t, b
           FROM unnest($2::text[], $3::bigint[], $4::text[], $5::text[]) AS u(d, s, t, b)
          WHERE s > coalesce(
                  (SELECT pruned_through_seq FROM public.history_retention WHERE dataset_id = $1),
                  0
                )
         ON CONFLICT (dataset_id, doc_id, seq) DO NOTHING",
        ds,
        &doc_ids,
        &seqs,
        &txns,
        &bodies
    )
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected())
}

async fn advance_scanned_seq_tx(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    seq: i64,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO public.history_retention (dataset_id, snapshot_scanned_seq)
         VALUES ($1, $2)
         ON CONFLICT (dataset_id) DO UPDATE
           SET snapshot_scanned_seq = GREATEST(
             public.history_retention.snapshot_scanned_seq,
             EXCLUDED.snapshot_scanned_seq
           )",
        ds,
        seq
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
