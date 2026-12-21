//! Generic periodic task runner ([`PeriodicTask`], [`run_periodic`]) with
//! delay-after-tick cadence (no burst catch-up on Postgres), bounded
//! exponential backoff, and graceful completion of any in-flight tick on
//! shutdown ([`ShutdownSignal`], the cancellation every worker loop
//! watches).

use std::fmt;
use std::future::Future;
use std::time::Duration;

use liberty_core::{Backoff, Jitter, JitterSource, Retry};
use tokio::sync::watch;

use super::{WorkerKind, WorkerMetrics};

/// Cooperative cancellation signal distributed to every background worker.
/// Dropping the owning [`BackgroundWorkers`](super::BackgroundWorkers) also triggers cancellation.
#[derive(Clone)]
pub(crate) struct ShutdownSignal(watch::Receiver<bool>);

impl ShutdownSignal {
    /// The signal of `stop`'s sender ([`BackgroundWorkers::start`](super::BackgroundWorkers::start)).
    pub(super) const fn new(stop: watch::Receiver<bool>) -> Self {
        Self(stop)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        *self.0.borrow()
    }

    pub(crate) async fn wait(&mut self) {
        if *self.0.borrow() {
            return;
        }
        loop {
            match self.0.changed().await {
                Ok(()) if *self.0.borrow() => return,
                Ok(()) => {}
                Err(error) => {
                    tracing::debug!(%error, "background shutdown channel closed; stopping");
                    return;
                }
            }
        }
    }
}

/// The wait after a failed tick: 1 s doubling to 30 s, with equal jitter.
/// Every node runs the same workers against one database; when it fails,
/// all of them fail together, and jitter keeps their retries apart.
const ERROR_BACKOFF: Backoff =
    Backoff::doubling(Duration::from_secs(1), Duration::from_secs(30)).with_jitter(Jitter::Equal);

/// Outcome of one periodic worker pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TickOutcome {
    /// No immediate follow-up work; wait one full period before the next pass.
    Idle,
    /// More bounded batches are ready; run the next pass immediately unless
    /// shutdown has been requested.
    MoreWork,
}

/// One typed periodic background task driven by [`run_periodic`].
pub(crate) trait PeriodicTask: Send {
    type Error: fmt::Display;

    fn kind(&self) -> WorkerKind;
    fn period(&self) -> Duration;
    fn tick(&mut self) -> impl Future<Output = Result<TickOutcome, Self::Error>> + Send;

    /// Finishes what the task still runs between ticks: called once, after
    /// the last tick. Most tasks finish within each tick.
    fn drain(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async { Ok(()) }
    }
}

/// A rate-limited batch pass: one bounded batch per [`Self::BATCH_PERIOD`]
/// while work remains, then quiet for [`Self::quiet_for`] after an empty or
/// final batch.
pub(super) trait BatchPass: Send {
    type Error: fmt::Display;

    const BATCH_PERIOD: Duration = Duration::from_secs(1);

    fn kind(&self) -> WorkerKind;
    fn quiet_for(&self) -> Duration;

    /// Runs one batch and returns `true` when more batches remain in this pass.
    fn run_batch(&mut self) -> impl Future<Output = Result<bool, Self::Error>> + Send;
}

/// Adapts a [`BatchPass`] to [`PeriodicTask`], enforcing its rate limit
/// (never returning [`TickOutcome::MoreWork`]) and quiet cooldown between
/// passes.
pub(super) struct RateLimitedWorker<P> {
    pass: P,
    quiet_until: Option<tokio::time::Instant>,
}

impl<P> RateLimitedWorker<P> {
    pub(super) const fn new(pass: P) -> Self {
        Self {
            pass,
            quiet_until: None,
        }
    }
}

impl<P: BatchPass> PeriodicTask for RateLimitedWorker<P> {
    type Error = P::Error;

    fn kind(&self) -> WorkerKind {
        self.pass.kind()
    }

    fn period(&self) -> Duration {
        P::BATCH_PERIOD
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        if self
            .quiet_until
            .is_some_and(|until| tokio::time::Instant::now() < until)
        {
            return Ok(TickOutcome::Idle);
        }
        self.quiet_until = None;
        if !self.pass.run_batch().await? {
            self.quiet_until = Some(tokio::time::Instant::now() + self.pass.quiet_for());
        }
        // Never `MoreWork`: the next batch waits one period (the rate limit).
        Ok(TickOutcome::Idle)
    }
}

/// Runs `task` periodically with delay-after-tick sleeping, exponential
/// error backoff, and graceful completion of any in-flight tick on shutdown.
pub(crate) async fn run_periodic<T: PeriodicTask>(
    task: T,
    stop: ShutdownSignal,
    metrics: Option<WorkerMetrics>,
) {
    run_periodic_with_backoff(task, ERROR_BACKOFF.retry(), stop, metrics).await;
}

/// [`run_periodic`] waiting `retry`'s schedule after a failed tick.
pub(super) async fn run_periodic_with_backoff<T: PeriodicTask, S: JitterSource>(
    mut task: T,
    mut retry: Retry<S>,
    mut stop: ShutdownSignal,
    metrics: Option<WorkerMetrics>,
) {
    let kind = task.kind();
    let period = task.period();
    tracing::info!(
        liberty.worker = %kind,
        period_ms = period.as_millis(),
        "background worker started"
    );

    while !stop.is_stopped() {
        let started = metrics.as_ref().map(|_| std::time::Instant::now());
        let result = task.tick().await;
        if let Some((metrics, start)) = metrics.as_ref().zip(started) {
            metrics.pass(kind, start.elapsed(), &result);
        }
        match result {
            Ok(TickOutcome::MoreWork) => {
                retry.reset();
            }
            Ok(TickOutcome::Idle) => {
                retry.reset();
                if stop.is_stopped() || !wait_or_stop(tokio::time::sleep(period), &mut stop).await {
                    break;
                }
            }
            Err(error) => {
                let delay = retry.next_delay();
                tracing::error!(
                    liberty.worker = %kind,
                    %error,
                    retry_in_ms = delay.as_millis(),
                    "background worker tick failed; backing off"
                );
                if stop.is_stopped() {
                    break;
                }
                if let Some(metrics) = &metrics {
                    metrics.backoff(kind, delay);
                }
                if !wait_or_stop(tokio::time::sleep(delay), &mut stop).await {
                    break;
                }
            }
        }
    }

    if let Err(error) = task.drain().await {
        tracing::error!(liberty.worker = %kind, %error, "background worker failed as it stopped");
    }
    tracing::info!(liberty.worker = %kind, "background worker stopped");
}

pub(super) async fn wait_or_stop<T>(
    wait: impl Future<Output = T>,
    stop: &mut ShutdownSignal,
) -> bool {
    tokio::select! {
        biased;
        () = stop.wait() => false,
        _ = wait => true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::{Notify, watch};

    use super::*;

    struct ControlledTick {
        started: Arc<Notify>,
        release: Arc<Notify>,
        completed: Arc<AtomicUsize>,
    }

    impl PeriodicTask for ControlledTick {
        type Error = &'static str;
        fn kind(&self) -> WorkerKind {
            WorkerKind::RELEASE_SCHEDULER
        }
        fn period(&self) -> Duration {
            Duration::from_secs(60)
        }
        async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
            self.started.notify_one();
            self.release.notified().await;
            self.completed.fetch_add(1, Ordering::SeqCst);
            Ok(TickOutcome::Idle)
        }
    }

    struct FlakyTick {
        attempts: Arc<AtomicUsize>,
        recovered: Arc<Notify>,
    }

    impl PeriodicTask for FlakyTick {
        type Error = &'static str;
        fn kind(&self) -> WorkerKind {
            WorkerKind::HISTORY_MAINTENANCE
        }
        fn period(&self) -> Duration {
            Duration::from_secs(60)
        }
        fn tick(&mut self) -> impl Future<Output = Result<TickOutcome, Self::Error>> + Send {
            std::future::ready(if self.attempts.fetch_add(1, Ordering::SeqCst) < 2 {
                Err("transient db error")
            } else {
                self.recovered.notify_one();
                Ok(TickOutcome::Idle)
            })
        }
    }

    fn error_waits(pick: fn(Duration) -> Duration) -> Vec<Duration> {
        let mut retry = ERROR_BACKOFF.retry_with(pick);
        (0..7).map(|_| retry.next_delay()).collect()
    }

    /// The error schedule: 1 s doubling to 30 s (the ceilings), each wait
    /// drawn from the upper half of its ceiling.
    #[test]
    fn a_failing_worker_backs_off_from_1_s_to_30_s() {
        let s = Duration::from_secs;
        assert_eq!(
            error_waits(|span| span),
            [s(1), s(2), s(4), s(8), s(16), s(30), s(30)]
        );
        let ms = Duration::from_millis;
        assert_eq!(
            error_waits(|_| Duration::ZERO),
            [ms(500), s(1), s(2), s(4), s(8), s(15), s(15)]
        );
    }

    #[tokio::test]
    async fn periodic_worker_drains_in_flight_tick_before_exiting_on_shutdown() {
        let (stop_tx, stop_rx) = watch::channel(false);
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let completed = Arc::new(AtomicUsize::new(0));
        let task = ControlledTick {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            completed: Arc::clone(&completed),
        };
        let handle = tokio::spawn(run_periodic(task, ShutdownSignal(stop_rx), None));

        started.notified().await;
        stop_tx.send(true).expect("receiver is alive");
        tokio::task::yield_now().await;
        assert!(!handle.is_finished(), "worker aborted an in-flight tick");
        assert_eq!(completed.load(Ordering::SeqCst), 0);

        release.notify_one();
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("worker exits promptly once in-flight tick completes")
            .expect("worker task did not panic");
        assert_eq!(completed.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn periodic_worker_backs_off_on_errors_and_recovers() {
        let (stop_tx, stop_rx) = watch::channel(false);
        let attempts = Arc::new(AtomicUsize::new(0));
        let recovered = Arc::new(Notify::new());
        let task = FlakyTick {
            attempts: Arc::clone(&attempts),
            recovered: Arc::clone(&recovered),
        };
        let handle = tokio::spawn(run_periodic_with_backoff(
            task,
            Backoff::doubling(Duration::from_millis(10), Duration::from_secs(30)).retry(),
            ShutdownSignal(stop_rx),
            None,
        ));

        tokio::time::timeout(Duration::from_secs(2), recovered.notified())
            .await
            .expect("worker recovered after transient errors");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);

        stop_tx.send(true).expect("receiver is alive");
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("worker stops immediately on shutdown")
            .expect("worker task did not panic");
    }
}
