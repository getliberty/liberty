//! Periodic background worker that drains tombstoned datasets in bounded
//! batches ([`Store::purge_deleted_datasets_once`], task MD4; human review:
//! data deletion).

use std::time::Duration;

use liberty_core::GcGrace;
use liberty_store::{DEFAULT_DATASET_PURGE_BATCH, DatasetPurgeOptions, Store, StoreError};

use super::{PeriodicTask, TickOutcome, WorkerKind};

/// Idle polling interval when no tombstoned datasets remain.
const DEFAULT_PURGE_PERIOD: Duration = Duration::from_secs(5);

/// Supervised periodic worker draining tombstoned datasets in bounded batches.
pub(super) struct DatasetPurgeWorker {
    store: Store,
    options: DatasetPurgeOptions,
    period: Duration,
}

impl DatasetPurgeWorker {
    pub(super) fn new(store: Store, gc_grace: GcGrace) -> Self {
        Self {
            store,
            options: DatasetPurgeOptions {
                batch_limit: DEFAULT_DATASET_PURGE_BATCH,
                gc_grace,
            },
            period: DEFAULT_PURGE_PERIOD,
        }
    }
}

impl PeriodicTask for DatasetPurgeWorker {
    type Error = StoreError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::DATASET_PURGE
    }

    fn period(&self) -> Duration {
        self.period
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        let report = self.store.purge_deleted_datasets_once(self.options).await?;
        if report.datasets_removed > 0 || report.rows_deleted > 0 || report.claims_deleted > 0 {
            tracing::info!(
                liberty.worker = %WorkerKind::DATASET_PURGE,
                datasets_removed = report.datasets_removed,
                rows_deleted = report.rows_deleted,
                claims_deleted = report.claims_deleted,
                more_work = report.more_work,
                "dataset purge pass completed"
            );
        }
        Ok(if report.more_work {
            TickOutcome::MoreWork
        } else {
            TickOutcome::Idle
        })
    }
}
