//! Daily worker that deletes audit rows older than
//! `LIBERTY_AUDIT_RETENTION_DAYS` through [`Service::prune_audit_batch`]:
//! the `audit.prune` command's batch, as `liberty audit prune` runs it,
//! audited as the instance itself (actor kind `system`, front end
//! `worker`; owner decisions `2026-12-18-owner-decisions-resolved` F1).
//! Not started while the retention is unset, the default: every row is
//! kept. Human review: it deletes audit rows.
//!
//! Rate-limited as the key re-wrap worker: one bounded batch
//! (`ManagementLimits::AUDIT_PRUNE_BATCH` rows) per [`BATCH_PERIOD`] while
//! batches come back full, then nothing for [`DAILY`]; the first pass runs
//! at start. The cutoff is a UTC midnight, so one pass a day prunes all a
//! day adds. Every node runs it: the batches only ever delete rows past
//! the same cutoff, so overlapping passes delete each row once.

use std::sync::Arc;
use std::time::Duration;

use liberty_manage::instance::{AuditPrune, Pruned};
use liberty_manage::{Error, Service};

use super::WorkerKind;
use super::periodic::{BatchPass, RateLimitedWorker};

/// The wait after a pass that left nothing past the cutoff.
const DAILY: Duration = Duration::from_hours(24);

/// What the worker needs: the management service and the retention.
pub(crate) struct AuditPruneWiring {
    pub(crate) service: Arc<Service>,
    /// Days of audit rows kept (at least the floor; the flag checks it).
    pub(crate) retention_days: u16,
}

/// One pass of pruning audit rows past the retention.
pub(super) struct AuditPrunePass {
    wiring: AuditPruneWiring,
}

/// Supervised periodic worker pruning audit rows past the retention.
pub(super) type AuditPruneWorker = RateLimitedWorker<AuditPrunePass>;

impl AuditPruneWorker {
    pub(super) const fn from_wiring(wiring: AuditPruneWiring) -> Self {
        Self::new(AuditPrunePass { wiring })
    }
}

/// Logs `done` and returns whether another batch remains in this pass.
fn log_pruned(done: &Pruned) -> bool {
    if done.pruned > 0 {
        tracing::info!(
            liberty.worker = %WorkerKind::AUDIT_PRUNE,
            pruned = done.pruned,
            before = %done.before,
            more = done.more,
            "deleted audit rows past the retention (LIBERTY_AUDIT_RETENTION_DAYS)"
        );
    }
    done.more
}

impl BatchPass for AuditPrunePass {
    type Error = Error;

    fn kind(&self) -> WorkerKind {
        WorkerKind::AUDIT_PRUNE
    }

    fn quiet_for(&self) -> Duration {
        DAILY
    }

    async fn run_batch(&mut self) -> Result<bool, Self::Error> {
        let retention_days = self.wiring.retention_days;
        let done = self
            .wiring
            .service
            .prune_audit_batch(AuditPrune { retention_days })
            .await?;
        Ok(log_pruned(&done))
    }
}

#[cfg(test)]
mod tests;
