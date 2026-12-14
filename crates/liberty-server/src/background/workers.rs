//! Concrete background worker adapters wired into [`super::BackgroundWorkers`].

use std::sync::Arc;
use std::time::Duration;

use liberty_api::CorsRevalidation;
use liberty_api::telemetry::GcTelemetry;
use liberty_assets::{GcError, GcReport, GcSweeper, ObjectStoreBlobs, StoreAssetCatalog};
use liberty_auth::TokenAuthenticator;
use liberty_core::{Clock, HistoryLimits, ReleaseLimits};
use liberty_store::{
    Catalog, ScheduledPublishAuthorizer, SequencerSweeper, Store, StoreError,
    run_history_maintenance_once, run_release_scheduler_once,
};
use tokio::time::MissedTickBehavior;

use super::periodic::wait_or_stop;
use super::{BlobGcConfig, PeriodicTask, ShutdownSignal, TickOutcome, WorkerKind, WorkerMetrics};

/// This node's sequencer sweeper ([`SequencerSweeper`]): one pass per
/// `WriteLimits::sweeper_period`.
pub(super) struct SequencerSweeperWorker {
    sweeper: SequencerSweeper,
}

impl SequencerSweeperWorker {
    pub(super) fn new(store: &Store) -> Self {
        Self {
            sweeper: store.sequencer_sweeper(),
        }
    }
}

impl PeriodicTask for SequencerSweeperWorker {
    type Error = StoreError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::SEQUENCER_SWEEPER
    }

    fn period(&self) -> Duration {
        self.sweeper.period()
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        self.sweeper.sweep().await?;
        Ok(TickOutcome::Idle)
    }
}

/// The API's CORS origin cache ([`CorsRevalidation`]): one pass per
/// period; while passes fail the cache is bypassed (fail closed).
pub(super) struct CorsRevalidationWorker {
    cors: CorsRevalidation,
}

impl CorsRevalidationWorker {
    pub(super) const fn new(cors: CorsRevalidation) -> Self {
        Self { cors }
    }
}

impl PeriodicTask for CorsRevalidationWorker {
    type Error = StoreError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::CORS_REVALIDATION
    }

    fn period(&self) -> Duration {
        self.cors.period()
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        self.cors.pass().await?;
        Ok(TickOutcome::Idle)
    }
}

pub(super) struct ReleaseSchedulerWorker {
    store: Store,
    limits: ReleaseLimits,
    authorizer: Arc<dyn ScheduledPublishAuthorizer>,
    clock: Arc<dyn Clock>,
    metrics: Option<WorkerMetrics>,
}

impl ReleaseSchedulerWorker {
    pub(super) fn new(
        store: Store,
        limits: ReleaseLimits,
        authorizer: Arc<dyn ScheduledPublishAuthorizer>,
        clock: Arc<dyn Clock>,
        metrics: Option<WorkerMetrics>,
    ) -> Self {
        Self {
            store,
            limits,
            authorizer,
            clock,
            metrics,
        }
    }
}

impl PeriodicTask for ReleaseSchedulerWorker {
    type Error = StoreError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::RELEASE_SCHEDULER
    }

    fn period(&self) -> Duration {
        self.limits.scheduler_period
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        let now = self.clock.timestamp()?;
        let report =
            run_release_scheduler_once(&self.store, self.limits, self.authorizer.as_ref(), now)
                .await?;
        if let Some(metrics) = &self.metrics {
            metrics.attempts(&report);
        }
        if report.claimed > 0 {
            tracing::info!(
                liberty.worker = %WorkerKind::RELEASE_SCHEDULER,
                claimed = report.claimed,
                published = report.published,
                failed = report.failed,
                cleaned = report.cleaned,
                has_more = report.has_more,
                "release scheduler pass completed"
            );
        }
        Ok(if report.has_more {
            TickOutcome::MoreWork
        } else {
            TickOutcome::Idle
        })
    }
}

pub(super) struct HistoryMaintenanceWorker {
    store: Store,
    limits: HistoryLimits,
}

impl HistoryMaintenanceWorker {
    pub(super) fn new(store: Store, limits: HistoryLimits) -> Self {
        Self { store, limits }
    }
}

impl PeriodicTask for HistoryMaintenanceWorker {
    type Error = StoreError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::HISTORY_MAINTENANCE
    }

    fn period(&self) -> Duration {
        self.limits.maintenance_period
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        let report = run_history_maintenance_once(&self.store, self.limits).await?;
        if report.pruned_transactions > 0 || report.snapshots_written > 0 {
            tracing::info!(
                liberty.worker = %WorkerKind::HISTORY_MAINTENANCE,
                pruned_transactions = report.pruned_transactions,
                squashed_documents = report.squashed_documents,
                snapshots_written = report.snapshots_written,
                has_more = report.has_more,
                "history maintenance pass completed"
            );
        }
        Ok(if report.has_more {
            TickOutcome::MoreWork
        } else {
            TickOutcome::Idle
        })
    }
}

pub(super) struct BlobGcWorker {
    sweeper: GcSweeper<ObjectStoreBlobs, StoreAssetCatalog>,
    period: Duration,
    telemetry: Option<GcTelemetry>,
}

impl BlobGcWorker {
    pub(super) fn new(config: BlobGcConfig, store: Store, telemetry: Option<GcTelemetry>) -> Self {
        let period = config.policy.period;
        let sweeper = GcSweeper::new(config.blobs, StoreAssetCatalog::new(store), config.policy);
        Self {
            sweeper,
            period,
            telemetry,
        }
    }
}

impl PeriodicTask for BlobGcWorker {
    type Error = GcError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::BLOB_GC
    }

    fn period(&self) -> Duration {
        self.period
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        let outcome = self.sweeper.sweep().await;
        if let Some(telemetry) = &self.telemetry {
            telemetry.observe(&outcome);
        }
        match outcome {
            Ok(report) => {
                log_gc_report(&report);
                Ok(TickOutcome::Idle)
            }
            Err(error) => {
                log_gc_report(&error.partial);
                Err(error)
            }
        }
    }
}

fn log_gc_report(report: &GcReport) {
    let failures = report.failures();
    if failures > 0 {
        tracing::warn!(
            liberty.worker = %WorkerKind::BLOB_GC,
            candidates = report.candidates,
            abandoned = report.abandoned,
            deleted = report.verdicts.deleted,
            staging_deleted = report.staging_deleted,
            orphans_deleted = report.orphans_deleted,
            object_failures = report.object_failures.len(),
            staging_failures = report.staging_failures.len(),
            orphan_failures = report.orphan_failures.len(),
            "blob gc sweep completed with item failures"
        );
    } else if report.candidates > 0
        || report.abandoned > 0
        || report.staging_deleted > 0
        || report.orphans_deleted > 0
    {
        tracing::info!(
            liberty.worker = %WorkerKind::BLOB_GC,
            candidates = report.candidates,
            abandoned = report.abandoned,
            deleted = report.verdicts.deleted,
            staging_deleted = report.staging_deleted,
            orphans_deleted = report.orphans_deleted,
            "blob gc sweep completed"
        );
    }
}

pub(super) async fn run_last_used_worker(
    tokens: Arc<TokenAuthenticator<Catalog>>,
    period: Duration,
    mut stop: ShutdownSignal,
) {
    tracing::info!(
        liberty.worker = %WorkerKind::TOKEN_LAST_USED,
        period_ms = period.as_millis(),
        "background worker started"
    );
    let mut ticks = tokio::time::interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // First tick runs after one interval; shutdown always performs a final flush.
    ticks.reset();
    while wait_or_stop(ticks.tick(), &mut stop).await {
        flush_last_used(&tokens, "retrying next tick").await;
    }
    flush_last_used(&tokens, "this use is not recorded").await;
    tracing::info!(liberty.worker = %WorkerKind::TOKEN_LAST_USED, "background worker stopped");
}

async fn flush_last_used(tokens: &TokenAuthenticator<Catalog>, then: &str) {
    if let Err(error) = tokens.flush_last_used().await {
        tracing::warn!(
            liberty.worker = %WorkerKind::TOKEN_LAST_USED,
            %error,
            "cannot record project token use (last_used_at); {then}"
        );
    }
}
