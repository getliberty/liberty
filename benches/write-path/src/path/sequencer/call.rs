//! SQL calls of the bench sequencer and sweeper.

use anyhow::{Result, bail};
use liberty_core::WriteLimits;
use sqlx::PgPool;
use uuid::Uuid;

use super::actor::{BATCH_LIMIT, CHANNEL, SWEEP_AGE_MS, SequencerHealth, Sequencing};
use crate::measure::{Probe, RoundTrips};

/// Who a node is to the lease, and how it sequences.
#[derive(Debug, Clone, Copy)]
pub(super) struct Node {
    pub(super) id: Uuid,
    pub(super) sequencing: Sequencing,
}

/// What one cycle call did.
pub(super) enum Called {
    /// Another node's lease was live: no cycle ran.
    Deferred,
    /// A cycle ran; `promised`: the node owes another (it leads, or just
    /// released the lease).
    Ran {
        hi: i64,
        stamped: i64,
        promised: bool,
    },
}

/// One cycle under `node`'s protocol.
pub(super) async fn call(pool: &PgPool, node: Node, ds: i32, forced: bool) -> Result<Called> {
    let (hi, stamped, lease): (Option<i64>, i64, String) = match node.sequencing {
        Sequencing::Leased | Sequencing::LeasedSync => {
            let sql = if node.sequencing == Sequencing::Leased {
                "SELECT hi, stamped, lease FROM liberty_write.sequence_led($1, $2, $3, $4, $5)"
            } else {
                "SELECT hi, stamped, lease FROM liberty_write.bench_sequence_led_sync($1, $2, $3, $4, $5)"
            };
            sqlx::query_as(sql)
                .bind(ds)
                .bind(BATCH_LIMIT)
                .bind(node.id)
                .bind(WriteLimits::DEFAULT.sequencer_lease.as_secs_f64())
                .bind(forced)
                .fetch_one(pool)
                .await?
        }
        Sequencing::Leaderless | Sequencing::Asynchronous => {
            sqlx::query_as(
                "SELECT hi, stamped, 'none' FROM liberty_write.bench_sequence($1, $2, $3)",
            )
            .bind(ds)
            .bind(BATCH_LIMIT)
            .bind(node.sequencing == Sequencing::Asynchronous)
            .fetch_one(pool)
            .await?
        }
    };
    match (lease.as_str(), hi) {
        ("deferred", None) => Ok(Called::Deferred),
        ("leading" | "released" | "none", Some(hi)) => Ok(Called::Ran {
            hi,
            stamped,
            promised: lease != "none",
        }),
        (lease, hi) => bail!("unexpected cycle outcome: lease {lease:?}, hi {hi:?}"),
    }
}

/// Records post-commit WAL LSNs for `ds` (flushing WAL if `flush`) and
/// returns `(newly_durable, unflushed)`.
pub(super) async fn publish(pool: &PgPool, ds: i32, flush: bool) -> Result<(bool, bool)> {
    Ok(sqlx::query_as(
        "SELECT newly_durable, unflushed FROM liberty_write.publish_sequenced($1, $2)",
    )
    .bind(ds)
    .bind(flush)
    .fetch_one(pool)
    .await?)
}

/// `NOTIFY liberty, '<ds>'` in its own statement; a failure is recorded
/// in `health` (the tailers' poll still delivers).
pub(super) async fn notify(
    pool: &PgPool,
    probe: &Probe,
    health: &SequencerHealth,
    ds: i32,
) -> Result<()> {
    RoundTrips::bump(&probe.trips.notify);
    if let Err(error) = sqlx::query("SELECT pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(ds.to_string())
        .execute(pool)
        .await
    {
        health.error(&anyhow::Error::new(error).context("notify"))?;
    }
    Ok(())
}

/// Sweeper pass: reclaim queue slots, flush orphaned watermarks, and return
/// each dataset's oldest pending age in ms.
pub(super) async fn sweep(
    pool: &PgPool,
    probe: &Probe,
    health: &SequencerHealth,
) -> Result<Vec<(i32, f64)>> {
    sqlx::query("SELECT * FROM liberty_write.reclaim_pending()")
        .execute(pool)
        .await?;
    let woke: Vec<i32> = sqlx::query_scalar("SELECT liberty_write.sweep_pending_flush($1)")
        .bind(SWEEP_AGE_MS / 1000.0)
        .fetch_all(pool)
        .await?;
    for ds in woke {
        notify(pool, probe, health, ds).await?;
    }
    Ok(sqlx::query_as(
        "SELECT p.dataset_id, (extract(epoch FROM clock_timestamp() - min(i.committed_at)) * 1000)::float8
           FROM txn_pending p JOIN txn_index i USING (dataset_id, txn_id)
          GROUP BY p.dataset_id",
    )
    .fetch_all(pool)
    .await?)
}
