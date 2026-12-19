//! M1: open-loop single-document patch transactions at a fixed rate.
//!
//! Each transaction reads the current document (no lock), applies the patch in Rust (as the
//! real store will, via the shared patch implementation), then commits in ONE autocommit
//! statement: optimistic `_rev` check + `seq` increment + document upsert + log insert
//! (+ `pg_notify`). The per-dataset `seq` row lock is therefore held only for the statement's
//! execution and the commit flush, not for client round trips.
//!
//! Latency is measured from the *scheduled* start (open loop, no coordinated omission), so
//! queueing for a pool connection or behind the `seq` row lock is included.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use hdrhistogram::Histogram;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::task::JoinSet;

use crate::generate::{DATASET, Layout, PROJECT, Rng, rev, ts};
use crate::stats::{histogram, record};

pub(crate) const CHANNEL: &str = "liberty_spike";

const READ: &str =
    "SELECT doc::text, rev, type FROM documents WHERE project = $1 AND dataset = $2 AND id = $3";

const COMMIT: &str = "WITH cur AS (
    SELECT id FROM documents WHERE project = $1 AND dataset = $2 AND id = $3 AND rev = $4 FOR UPDATE
), s AS (
    UPDATE dataset_seq SET seq = seq + 1
    WHERE project = $1 AND dataset = $2 AND EXISTS (SELECT 1 FROM cur) RETURNING seq
), d AS (
    INSERT INTO documents (project, dataset, id, type, rev, seq, updated_at, doc)
    SELECT $1, $2, $3, $5, $6, s.seq, now(), $7::jsonb FROM s
    ON CONFLICT (project, dataset, id) DO UPDATE
      SET rev = excluded.rev, seq = excluded.seq, updated_at = excluded.updated_at, doc = excluded.doc
    RETURNING 1
), t AS (
    INSERT INTO transactions (project, dataset, seq, committed_at, mutations, effects)
    SELECT $1, $2, s.seq, now(), $8::jsonb, $9::jsonb FROM s RETURNING 1
)
SELECT s.seq FROM s";

const COMMIT_NOTIFY_TAIL: &str = ", pg_notify('liberty_spike', '')";

/// One committed transaction: its `seq`, when the commit statement was sent and acknowledged.
pub(crate) struct Commit {
    pub(crate) seq: i64,
    pub(crate) sent: Instant,
    pub(crate) acked: Instant,
}

pub(crate) struct WriteResult {
    pub(crate) target: u32,
    pub(crate) achieved: f64,
    /// From scheduled start to commit ack (includes all queueing).
    pub(crate) latency: Histogram<u64>,
    /// From statement send to ack (the commit statement alone).
    pub(crate) commit_stmt: Histogram<u64>,
    pub(crate) errors: u64,
    pub(crate) conflicts: u64,
    pub(crate) first_error: Option<String>,
    pub(crate) commits: Vec<Commit>,
    pub(crate) wall: Duration,
}

fn commit_sql(notify: bool) -> String {
    if notify {
        format!("{COMMIT}{COMMIT_NOTIFY_TAIL}")
    } else {
        COMMIT.to_owned()
    }
}

/// A patched document ready to commit (the read + patch half of a transaction).
pub(crate) struct Prepared {
    pub(crate) id: String,
    pub(crate) old_rev: String,
    pub(crate) new_rev: String,
    pub(crate) ty: String,
    pub(crate) doc: String,
    pub(crate) mutations: String,
    pub(crate) effects: String,
}

/// How transactions are committed.
#[derive(Clone)]
pub(crate) enum Mode {
    /// Every transaction commits itself: one autocommit statement, one WAL flush each.
    Single { notify: bool },
    /// Every transaction is handed to the dataset's single writer task (group commit).
    Batched(crate::batch::Writer),
}

/// Reads one random document (no lock) and applies the patch in Rust.
async fn prepare(pool: &PgPool, layout: &Layout, rng: &mut Rng) -> Result<Prepared> {
    let (id, _) = layout.id_at(rng.below(layout.total()));
    let (text, old_rev, ty): (String, String, String) = sqlx::query_as(READ)
        .bind(PROJECT)
        .bind(DATASET)
        .bind(&id)
        .fetch_one(pool)
        .await?;
    let mut doc: Value = serde_json::from_str(&text)?;
    let new_rev = rev(rng);
    let title = format!("Edited {}", rng.next_u64() % 1_000_000);
    let priority = rng.below(1000);
    let now = ts(i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    )?)?;
    doc["title"] = json!(title);
    doc["_rev"] = json!(new_rev);
    doc["_updatedAt"] = json!(now);
    if let Some(meta) = doc.pointer_mut("/seo/meta") {
        meta["priority"] = json!(priority);
    }
    let mutations = json!([{"patch": {"id": id, "ifRevisionID": old_rev,
        "set": {"title": title, "seo.meta.priority": priority}}}]);
    let effects =
        json!({"id": id, "apply": [[0, {"title": title}], [1, priority]], "rev": new_rev});
    Ok(Prepared {
        id,
        old_rev,
        new_rev,
        ty,
        doc: doc.to_string(),
        mutations: mutations.to_string(),
        effects: effects.to_string(),
    })
}

/// Commits one prepared transaction on its own. `Ok(None)` = `_rev` conflict.
async fn commit_single(pool: &PgPool, sql: &str, p: Prepared) -> Result<Option<(i64, Instant)>> {
    let mut conn = pool.acquire().await?;
    let sent = Instant::now();
    let seq: Option<(i64,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(PROJECT)
        .bind(DATASET)
        .bind(&p.id)
        .bind(&p.old_rev)
        .bind(&p.ty)
        .bind(&p.new_rev)
        .bind(p.doc)
        .bind(p.mutations)
        .bind(p.effects)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(seq.map(|s| (s.0, sent)))
}

async fn patch_one(
    pool: &PgPool,
    mode: &Mode,
    sql: &str,
    layout: &Layout,
    rng: &mut Rng,
) -> Result<Option<(i64, Instant)>> {
    let p = prepare(pool, layout, rng).await?;
    match mode {
        Mode::Single { .. } => commit_single(pool, sql, p).await,
        Mode::Batched(w) => w.commit(p).await,
    }
}

/// Drives `rate` transactions per second for `secs` seconds, open loop.
pub(crate) async fn run(
    pool: &PgPool,
    layout: &Arc<Layout>,
    rate: u32,
    secs: u64,
    mode: &Mode,
) -> Result<WriteResult> {
    let notify = matches!(mode, Mode::Single { notify: true });
    let sql: Arc<str> = commit_sql(notify).into();
    let total = u64::from(rate) * secs;
    let interval = Duration::from_secs_f64(1.0 / f64::from(rate));
    let in_flight = Arc::new(AtomicU64::new(0));
    let mut set = JoinSet::new();
    let start = Instant::now();
    let mut aborted = false;
    for k in 0..total {
        let due = start + interval.mul_f64(k as f64);
        let now = Instant::now();
        if due > now {
            tokio::time::sleep_until(due.into()).await;
        }
        if in_flight.load(Ordering::Relaxed) > 4_000 {
            aborted = true; // hopelessly saturated: stop offering load
            break;
        }
        in_flight.fetch_add(1, Ordering::Relaxed);
        let (pool, layout, sql, in_flight, mode) = (
            pool.clone(),
            layout.clone(),
            sql.clone(),
            in_flight.clone(),
            mode.clone(),
        );
        set.spawn(async move {
            let mut rng = Rng::new(0xBEEF ^ (k << 20) ^ u64::from(rate));
            let mut conflicts = 0u64;
            let r = loop {
                match patch_one(&pool, &mode, &sql, &layout, &mut rng).await {
                    Ok(None) if conflicts < 5 => conflicts += 1,
                    other => break other,
                }
            };
            in_flight.fetch_sub(1, Ordering::Relaxed);
            (due, Instant::now(), r, conflicts)
        });
    }
    let mut out = WriteResult {
        target: rate,
        achieved: 0.0,
        latency: histogram()?,
        commit_stmt: histogram()?,
        errors: u64::from(aborted),
        conflicts: 0,
        first_error: None,
        commits: Vec::with_capacity(usize::try_from(total)?),
        wall: Duration::ZERO,
    };
    let mut last_ack = start;
    while let Some(j) = set.join_next().await {
        let (due, acked, r, conflicts) = j?;
        out.conflicts += conflicts;
        match r {
            Ok(Some((seq, sent))) => {
                record(&mut out.latency, acked.saturating_duration_since(due));
                record(&mut out.commit_stmt, acked.saturating_duration_since(sent));
                out.commits.push(Commit { seq, sent, acked });
                last_ack = last_ack.max(acked);
            }
            Ok(None) => out.errors += 1,
            Err(e) => {
                out.errors += 1;
                out.first_error.get_or_insert_with(|| e.to_string());
            }
        }
    }
    out.wall = last_ack.saturating_duration_since(start);
    out.achieved = out.commits.len() as f64 / out.wall.as_secs_f64().max(1e-9);
    Ok(out)
}
