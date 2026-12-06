//! The sweeper (W4 brief §2.4): every node, every
//! `WriteLimits::sweeper_period`, finds each dataset's oldest pending
//! transaction (`sweeper.sql`) and forces a sequencer cycle for a
//! dataset whose oldest one has waited `sweeper_age`: a node that
//! committed it, or the dataset's sequencing leader, may be gone, so the
//! cycle does not defer to a lease (`Sequencer::force`). Above `pending_alert_age` it alerts once per
//! episode. Not a readiness probe. Ages come from this node's monotonic
//! clock (when it first saw that row as the oldest), so `txn_pending`
//! needs no timestamp and no wall clock is compared across nodes.
//!
//! Each period it also empties drained slots of the queue's partition ring
//! (`liberty_write.reclaim_pending`, migration 0122), so rows a long
//! snapshot retains never slow the sequencer. It never waits for a lock;
//! a slot in use is tried again next period. Human review: concurrency.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use liberty_core::WriteLimits;
use sqlx::PgPool;

use crate::error::StoreError;
use crate::log::notify::wake;
use crate::log::sequencer::Sequencer;
use crate::sqlstate::ErrorType;

/// What the sweeper remembers of one dataset's oldest pending row.
struct Oldest {
    txn: String,
    since: Instant,
    alerted: bool,
}

/// This node's sweeper: one pass per call to [`Self::sweep`], every
/// [`Self::period`]. The server's periodic runner drives it (backoff after
/// a failed pass, shutdown, pass metrics); it remembers each dataset's
/// oldest pending row between passes.
pub struct SequencerSweeper {
    sequencer: Sequencer,
    limits: WriteLimits,
    oldest: HashMap<i32, Oldest>,
}

impl SequencerSweeper {
    pub(crate) fn new(sequencer: Sequencer, limits: &WriteLimits) -> Self {
        Self {
            sequencer,
            limits: *limits,
            oldest: HashMap::new(),
        }
    }

    /// The time between two passes (`WriteLimits::sweeper_period`).
    pub const fn period(&self) -> Duration {
        self.limits.sweeper_period
    }

    /// One pass: empties drained queue slots ([`reclaim`]), publishes and
    /// flushes any orphaned async sequencer guard rows ([`sweep_flushes`]),
    /// then reads each dataset's oldest pending transaction (one statement)
    /// and schedules or alerts for those that waited too long. A failed read
    /// changes nothing remembered. O(datasets with pending rows).
    pub async fn sweep(&mut self) -> Result<(), StoreError> {
        reclaim(self.sequencer.pool()).await;
        sweep_flushes(self.sequencer.pool(), self.limits.sweeper_age).await;
        let rows = sqlx::query_file!("src/log/sweeper.sql")
            .fetch_all(self.sequencer.pool())
            .await?;
        let now = Instant::now();
        let mut seen = HashMap::with_capacity(rows.len());
        for row in rows {
            let entry = match self.oldest.remove(&row.dataset_id) {
                Some(entry) if entry.txn == row.txn_id => entry,
                _ => Oldest {
                    txn: row.txn_id,
                    since: now,
                    alerted: false,
                },
            };
            let judged = judge(&self.sequencer, &self.limits, row.dataset_id, entry, now);
            seen.insert(row.dataset_id, judged);
        }
        self.oldest = seen;
        Ok(())
    }
}

/// Empties the queue slots no writer uses that hold no row. A failure is
/// logged at `error`; the next period tries again (a slot left full only
/// costs the sequencer the rows it retains).
async fn reclaim(pool: &PgPool) {
    let result = sqlx::query!(
        r#"SELECT truncated AS "truncated!", busy AS "busy!", occupied AS "occupied!"
             FROM liberty_write.reclaim_pending()"#
    )
    .fetch_one(pool)
    .await;
    match result {
        Ok(row) if row.truncated > 0 => tracing::debug!(
            truncated = row.truncated,
            busy = row.busy,
            occupied = row.occupied,
            "emptied drained pending-queue slots"
        ),
        Ok(_) => {}
        Err(error) => {
            tracing::error!(error.type = %ErrorType::of(&error), "the sweeper could not empty drained pending-queue slots");
        }
    }
}

/// Publishes, flushes and prunes any async sequencer guard rows left in
/// `sequencer_pending_flush` (for example after a sequencer node died between
/// `sequence_led` and `publish_sequenced`), waking listeners for each dataset
/// whose durable ceiling advanced. A failure is logged at `error`; the next
/// period tries again.
async fn sweep_flushes(pool: &PgPool, min_age: Duration) {
    let result = sqlx::query_scalar!(
        r#"SELECT ds AS "ds!" FROM liberty_write.sweep_pending_flush($1) AS ds"#,
        min_age.as_secs_f64()
    )
    .fetch_all(pool)
    .await;
    match result {
        Ok(datasets) => {
            for ds in datasets {
                wake(pool, ds).await;
            }
        }
        Err(error) => {
            tracing::error!(error.type = %ErrorType::of(&error), "the sweeper could not flush pending sequencer watermarks");
        }
    }
}

/// Schedules or alerts for one dataset; returns what to remember.
fn judge(
    sequencer: &Sequencer,
    limits: &WriteLimits,
    ds: i32,
    mut entry: Oldest,
    now: Instant,
) -> Oldest {
    let age = now.duration_since(entry.since);
    if age >= limits.sweeper_age {
        sequencer.force(ds);
    }
    if age >= limits.pending_alert_age && !entry.alerted {
        entry.alerted = true;
        tracing::error!(
            dataset = ds,
            txn = %entry.txn,
            age_ms = age.as_millis(),
            "a committed transaction has waited too long to be sequenced"
        );
    }
    entry
}
