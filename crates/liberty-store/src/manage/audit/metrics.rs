//! Instance-wide write-queue and webhook backlog counts for `instance.metrics`.
//! Every count stops at `cap + 1` so an instance with a large backlog stays
//! bounded in `O(cap)` index entries. Human review: instance scope only.

use sqlx::PgConnection;

use crate::error::StoreError;
use crate::log::invalid;
use crate::manage::{ManageCatalog, TenantScope};

/// Bounded point-in-time counts of unsequenced transactions, unflushed
/// sequencer batches, and queued or failed webhook messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueHealthRow {
    /// Committed transactions not yet sequenced (`public.txn_pending`).
    pub pending_txns: u64,
    /// Sequencer batches awaiting durable flush (`public.sequencer_pending_flush`).
    pub unflushed_sequencer_batches: u64,
    /// Webhook messages queued, sending, or awaiting retry.
    pub webhook_pending: u64,
    /// Webhook messages in terminal failure.
    pub webhook_failed: u64,
    /// Whether any count hit the per-table probe cap.
    pub capped: bool,
}

fn probed(column: &'static str, raw: i64, cap: u32) -> Result<(u64, bool), StoreError> {
    let count = u64::try_from(raw).map_err(|error| invalid(column, raw, error))?;
    let cap = u64::from(cap);
    Ok((count.min(cap), count > cap))
}

impl ManageCatalog {
    /// Reads bounded instance-wide queue health counts in one round trip.
    /// Fails closed when `scope` is not instance-wide. `O(cap)`.
    pub async fn queue_health(
        conn: &mut PgConnection,
        scope: &TenantScope,
        cap: u32,
    ) -> Result<QueueHealthRow, StoreError> {
        if !scope.is_instance() {
            return Err(StoreError::Invariant(
                "queue_health requires instance scope",
            ));
        }
        let probe = i64::from(cap) + 1;
        let (pending_txns, unflushed, webhook_pending, webhook_failed): (i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT \
                   (SELECT count(*) FROM (SELECT 1 FROM public.txn_pending LIMIT $1) t), \
                   (SELECT count(*) FROM (SELECT 1 FROM public.sequencer_pending_flush LIMIT $1) s), \
                   (SELECT count(*) FROM (SELECT 1 FROM public.webhook_messages \
                      WHERE status IN ('queued', 'sending', 'transientFailure') LIMIT $1) wp), \
                   (SELECT count(*) FROM (SELECT 1 FROM public.webhook_messages \
                      WHERE status = 'failure' LIMIT $1) wf)",
            )
            .bind(probe)
            .fetch_one(conn)
            .await?;
        let (pending_txns, c1) = probed("txn_pending", pending_txns, cap)?;
        let (unflushed_sequencer_batches, c2) = probed("sequencer_pending_flush", unflushed, cap)?;
        let (webhook_pending, c3) = probed("webhook_messages.pending", webhook_pending, cap)?;
        let (webhook_failed, c4) = probed("webhook_messages.failed", webhook_failed, cap)?;
        Ok(QueueHealthRow {
            pending_txns,
            unflushed_sequencer_batches,
            webhook_pending,
            webhook_failed,
            capped: c1 || c2 || c3 || c4,
        })
    }
}
