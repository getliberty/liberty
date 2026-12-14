//! Supervised background workers started alongside `liberty serve` and
//! drained cleanly on shutdown:
//!
//! - **Sequencer sweeper**: stamps uncommitted-sequence transactions.
//! - **Release scheduler**: claims and publishes due scheduled releases.
//! - **History maintenance**: prunes expired history and writes snapshots.
//! - **Dataset purge**: drains tombstoned datasets in bounded batches.
//! - **Asset blob GC**: sweeps unreferenced blobs, stale staging uploads, and
//!   orphaned derivatives when `LIBERTY_BLOB_URL` is configured.
//! - **Token `last_used_at` flusher**: coalesces usage updates and flushes once
//!   more on shutdown.
//! - **Access revalidation**: reads the followed projects' access
//!   generations, so membership changes reach cached credentials and open
//!   listeners on this node.
//! - **CORS revalidation**: an origin change on any node reaches this one.
//! - **Webhooks** (`webhooks`): enqueue from the transaction log, and
//!   delivery.
//! - **Key re-wrap** (`key_rewrap`): moves sealed values off retiring keys.
//! - **Audit prune** (`audit_prune`): once a day, deletes audit rows past
//!   `LIBERTY_AUDIT_RETENTION_DAYS` (unset: not started).
//!
//! Periodic workers run under [`periodic::run_periodic`] with
//! `MissedTickBehavior::Delay`, bounded exponential backoff, and graceful
//! completion of in-flight database passes within the shutdown grace window.
//! - `metrics`: duration, retry delay and scheduled release results.

mod access;
mod audit_prune;
mod dataset_purge;
mod key_rewrap;
mod metrics;
mod periodic;
mod webhooks;
mod workers;

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use liberty_api::CorsRevalidation;
use liberty_api::telemetry::GcTelemetry;
use liberty_assets::{GcPolicy, ObjectStoreBlobs};
use liberty_auth::{AccessGenerations, RoleScheduledPublishAuthorizer, TokenAuthenticator};
use liberty_core::{Clock, Limits};
use liberty_manage::Service;
use liberty_store::{Catalog, ScheduledPublishAuthorizer, Store};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use self::access::AccessRevalidationWorker;
pub(crate) use self::audit_prune::AuditPruneWiring;
use self::audit_prune::AuditPruneWorker;
use self::dataset_purge::DatasetPurgeWorker;
use self::key_rewrap::KeyRewrapWorker;
pub(crate) use self::metrics::WorkerMetrics;
pub(crate) use self::periodic::{PeriodicTask, ShutdownSignal, TickOutcome, run_periodic};
pub(crate) use self::webhooks::WebhookWiring;
pub(crate) use self::webhooks::pinned_client;
use self::workers::{
    BlobGcWorker, CorsRevalidationWorker, HistoryMaintenanceWorker, ReleaseSchedulerWorker,
    SequencerSweeperWorker,
};

/// Identifies a supervised server background worker in logs and
/// diagnostics: its label, one constant per worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkerKind(&'static str);

impl WorkerKind {
    pub(crate) const SEQUENCER_SWEEPER: Self = Self("sequencer_sweeper");
    pub(crate) const RELEASE_SCHEDULER: Self = Self("release_scheduler");
    pub(crate) const HISTORY_MAINTENANCE: Self = Self("history_maintenance");
    pub(crate) const DATASET_PURGE: Self = Self("dataset_purge");
    pub(crate) const BLOB_GC: Self = Self("blob_gc");
    pub(crate) const TOKEN_LAST_USED: Self = Self("token_last_used");
    pub(crate) const ACCESS_REVALIDATION: Self = Self("access_revalidation");
    pub(crate) const CORS_REVALIDATION: Self = Self("cors_revalidation");
    pub(crate) const WEBHOOK_ENQUEUE: Self = Self("webhook_enqueue");
    pub(crate) const WEBHOOK_DELIVERY: Self = Self("webhook_delivery");
    pub(crate) const KEY_REWRAP: Self = Self("key_rewrap");
    pub(crate) const AUDIT_PRUNE: Self = Self("audit_prune");

    pub(crate) const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for WorkerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Optional blob garbage-collection configuration when an object store is
/// attached (`LIBERTY_BLOB_URL`).
#[derive(Clone)]
pub(crate) struct BlobGcConfig {
    pub(crate) blobs: ObjectStoreBlobs,
    pub(crate) policy: GcPolicy,
}

/// Everything [`BackgroundWorkers::start`] needs to spawn the server's
/// background tasks.
pub(crate) struct BackgroundConfig {
    pub(crate) store: Store,
    pub(crate) limits: Limits,
    pub(crate) tokens: Option<Arc<TokenAuthenticator<Catalog>>>,
    /// The access generations the authenticator's caches follow.
    pub(crate) access: Option<AccessGenerations>,
    /// The API's CORS origin cache (`None`: not started).
    pub(crate) cors: Option<CorsRevalidation>,
    pub(crate) blob_gc: Option<BlobGcConfig>,
    /// Counts each blob GC sweep into the `liberty.gc.*` metrics (`None`
    /// when metrics are not exported).
    pub(crate) gc_telemetry: Option<GcTelemetry>,
    pub(crate) metrics: Option<WorkerMetrics>,
    /// The time the release scheduler compares `publishAt` against
    /// (production: `liberty_store::SystemClock`; tests inject one ahead
    /// of real time so a release scheduled safely in the future is due).
    pub(crate) clock: Arc<dyn Clock>,
    /// The webhook workers' keys, resolver and TLS (`None`: not started).
    pub(crate) webhooks: Option<WebhookWiring>,
    /// The management service whose keys the re-wrap worker moves values
    /// to (`None`: no key file, not started).
    pub(crate) key_rewrap: Option<Arc<Service>>,
    /// The audit prune worker's service and retention (`None`: rows are
    /// kept, not started).
    pub(crate) audit_prune: Option<AuditPruneWiring>,
}

/// How [`BackgroundWorkers::shutdown`] went: the workers that did not stop on
/// their own (empty when every worker drained and stopped by itself). Each is
/// already logged where it happened.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkersShutdown {
    /// Workers that panicked or were cancelled before shutdown.
    pub(crate) abnormal: Vec<WorkerKind>,
    /// Workers still running at the end of the grace window, then aborted.
    pub(crate) aborted: Vec<WorkerKind>,
}

struct NamedWorker {
    kind: WorkerKind,
    handle: JoinHandle<()>,
}

/// Supervises all background tasks for one `liberty serve` process.
#[must_use]
pub(crate) struct BackgroundWorkers {
    stop: watch::Sender<bool>,
    workers: Vec<NamedWorker>,
}

impl BackgroundWorkers {
    /// Spawns the configured background workers on the current Tokio runtime.
    pub(crate) fn start(config: BackgroundConfig) -> Self {
        let (stop, rx) = watch::channel(false);
        let signal = ShutdownSignal::new(rx);
        let mut list = Vec::with_capacity(12);

        let sweeper = SequencerSweeperWorker::new(&config.store);
        list.push(spawn_periodic(sweeper, &signal, config.metrics.clone()));

        let authorizer: Arc<dyn ScheduledPublishAuthorizer> =
            Arc::new(RoleScheduledPublishAuthorizer::new(config.store.clone()));
        let release = ReleaseSchedulerWorker::new(
            config.store.clone(),
            config.limits.releases,
            authorizer,
            Arc::clone(&config.clock),
            config.metrics.clone(),
        );
        if let Some(wiring) = config.webhooks {
            let limits = config.limits.webhooks;
            let metrics = config.metrics.clone();
            let (enqueue, deliver) =
                webhooks::workers(&config.store, &wiring, limits, &config.clock, metrics);
            list.push(spawn_periodic(enqueue, &signal, config.metrics.clone()));
            list.push(spawn_periodic(deliver, &signal, config.metrics.clone()));
        }
        let history = HistoryMaintenanceWorker::new(config.store.clone(), config.limits.history);
        let purge = DatasetPurgeWorker::new(config.store.clone(), config.limits.assets.gc_grace);
        list.push(spawn_periodic(release, &signal, config.metrics.clone()));
        list.push(spawn_periodic(history, &signal, config.metrics.clone()));
        list.push(spawn_periodic(purge, &signal, config.metrics.clone()));
        let rewrap = config.key_rewrap.map(KeyRewrapWorker::for_service);
        list.extend(rewrap.map(|task| spawn_periodic(task, &signal, config.metrics.clone())));
        let prune = config.audit_prune.map(AuditPruneWorker::from_wiring);
        list.extend(prune.map(|task| spawn_periodic(task, &signal, config.metrics.clone())));
        let cors = config.cors.map(CorsRevalidationWorker::new);
        list.extend(cors.map(|task| spawn_periodic(task, &signal, config.metrics.clone())));
        if let Some(generations) = config.access {
            let access = AccessRevalidationWorker::new(generations);
            list.push(spawn_periodic(access, &signal, config.metrics));
        }

        if let Some(blob_gc) = config.blob_gc {
            // GC already reports its own sweep health and object-level outcomes.
            let gc = BlobGcWorker::new(blob_gc, config.store, config.gc_telemetry);
            list.push(spawn_periodic(gc, &signal, None));
        }

        if let Some(tokens) = config.tokens {
            let period = config.limits.auth.last_used_flush;
            list.push(spawn_named(WorkerKind::TOKEN_LAST_USED, async move {
                workers::run_last_used_worker(tokens, period, signal).await;
            }));
        }

        Self {
            stop,
            workers: list,
        }
    }

    /// Number of running background workers managed by this supervisor.
    pub(crate) fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Signals every worker to stop, waits up to `grace` (shared across all
    /// workers) for in-flight work to drain cleanly, and aborts only stragglers.
    pub(crate) async fn shutdown(self, grace: Duration) -> WorkersShutdown {
        if self.stop.send(true).is_err() {
            tracing::debug!("all background workers had already exited before shutdown");
        }
        let deadline = Instant::now() + grace;
        let mut report = WorkersShutdown::default();
        for mut worker in self.workers {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, &mut worker.handle).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    report.abnormal.push(worker.kind);
                    tracing::error!(
                        liberty.worker = %worker.kind,
                        %error,
                        "background worker terminated abnormally"
                    );
                }
                Err(elapsed) => {
                    report.aborted.push(worker.kind);
                    tracing::warn!(
                        liberty.worker = %worker.kind,
                        %elapsed,
                        grace_ms = grace.as_millis(),
                        "background worker exceeded shutdown grace; aborting"
                    );
                    worker.handle.abort();
                    if let Err(error) = worker.handle.await
                        && !error.is_cancelled()
                    {
                        tracing::error!(
                            liberty.worker = %worker.kind,
                            %error,
                            "aborted background worker panicked"
                        );
                    }
                }
            }
        }
        report
    }
}

fn spawn_periodic<T: PeriodicTask + 'static>(
    task: T,
    signal: &ShutdownSignal,
    metrics: Option<WorkerMetrics>,
) -> NamedWorker
where
    T::Error: Send,
{
    spawn_named(task.kind(), run_periodic(task, signal.clone(), metrics))
}

fn spawn_named(kind: WorkerKind, fut: impl Future<Output = ()> + Send + 'static) -> NamedWorker {
    NamedWorker {
        kind,
        handle: tokio::spawn(fut),
    }
}

#[cfg(test)]
mod tests;
