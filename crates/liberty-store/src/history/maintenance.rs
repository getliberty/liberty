//! Background history retention pruning and periodic document snapshots
//! (`run_history_maintenance`, migrations `0012_dataset_history.sql` and
//! `0073_history_snapshots.sql`; M5 Task H2).

use std::future::Future;

use liberty_core::HistoryLimits;

use super::retention::prune_retention;
use super::snapshots::{SnapshotPass, build_snapshots};
use crate::clock::poll_until_shutdown;
use crate::error::StoreError;
use crate::store::Store;

/// Summary of one bounded history maintenance pass (retention pruning and
/// periodic document snapshot building).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryMaintenanceReport {
    /// Sequenced transactions pruned by retention in this pass.
    pub pruned_transactions: u64,
    /// Surviving documents written as `createSquashed` boundary entries.
    pub squashed_documents: u64,
    /// Periodic document snapshots written in this pass.
    pub snapshots_written: u64,
    /// Whether another pass has immediate bounded work remaining.
    pub has_more: bool,
}

/// Runs one bounded history maintenance pass across all live datasets:
/// retention pruning first (so snapshots are never built for rows about to be
/// pruned), then periodic snapshots when `limits.snapshot_every` is `Some`.
pub async fn run_history_maintenance_once(
    store: &Store,
    limits: HistoryLimits,
) -> Result<HistoryMaintenanceReport, StoreError> {
    let retention = prune_retention(&store.pool).await?;
    let snapshots = match limits.snapshot_every {
        Some(every) => build_snapshots(&store.pool, every).await?,
        None => SnapshotPass::default(),
    };
    Ok(HistoryMaintenanceReport {
        pruned_transactions: retention.pruned_transactions,
        squashed_documents: retention.squashed_documents,
        snapshots_written: snapshots.snapshots_written,
        has_more: retention.has_more || snapshots.has_more,
    })
}

/// Runs background history maintenance (retention pruning and periodic
/// snapshots) until `shutdown` completes. When a bounded pass reports
/// `has_more`, the next pass runs immediately (checking `shutdown` between
/// passes); otherwise it sleeps `limits.maintenance_period`.
///
/// # Error contract
///
/// Any [`StoreError`] from a pass propagates immediately (`Err(error)`) rather
/// than being swallowed; the server's background supervisor logs the failure
/// and restarts the worker with backoff.
pub async fn run_history_maintenance(
    store: Store,
    limits: HistoryLimits,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), StoreError> {
    poll_until_shutdown(limits.maintenance_period, shutdown, || async {
        Ok(run_history_maintenance_once(&store, limits).await?.has_more)
    })
    .await
}

/// Acquires the history-maintenance locks in the global order (`crate::locks`):
/// verifies `READ COMMITTED` (`caller`), takes `LockClass::Dataset` shared,
/// checks `public.live_datasets`, and takes `LockClass::Sequencer` in `mode`.
/// Returns `Ok(false)` when `ds` is already tombstoned/deleted.
pub(in crate::history) async fn lock_live_dataset(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ds: i32,
    caller: &str,
    mode: crate::locks::LockMode,
) -> Result<bool, StoreError> {
    sqlx::query!("SELECT liberty_write.assert_read_committed($1)", caller)
        .execute(&mut **tx)
        .await?;
    crate::locks::dataset_live_lock(tx, ds).await?;
    let alive = sqlx::query_scalar!(
        "SELECT 1 AS \"one!\" FROM public.live_datasets WHERE dataset_id = $1",
        ds
    )
    .fetch_optional(&mut **tx)
    .await?;
    if alive.is_none() {
        return Ok(false);
    }
    crate::locks::take(tx, crate::locks::LockClass::Sequencer, ds, mode).await?;
    Ok(true)
}
