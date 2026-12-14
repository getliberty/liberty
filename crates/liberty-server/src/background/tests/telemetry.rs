//! Observe worker behaviour through the actual recorder port.

use std::sync::Mutex;

use liberty_api::telemetry::{Attribute, AttributeValue, Recorder};
use liberty_core::Backoff;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_store::ReleaseSchedulerReport;

use super::*;
use crate::background::periodic::run_periodic_with_backoff;

#[derive(Default, Debug)]
pub(super) struct Capture {
    attempts: Mutex<Vec<(&'static str, u64)>>,
    passes: Mutex<Vec<(&'static str, &'static str)>>,
    delays: Mutex<Vec<(&'static str, Duration)>>,
}

fn label(attribute: Attribute, key: AttributeKey) -> &'static str {
    assert_eq!(attribute.key, key);
    let AttributeValue::Static(label) = attribute.value else {
        panic!("expected a closed label")
    };
    label
}

impl Recorder for Capture {
    fn add(&self, counter: Counter, value: u64, attrs: &[Attribute]) {
        assert_eq!(counter, Counter::ReleaseAttempts);
        let [result] = attrs else {
            panic!("unexpected job labels: {attrs:?}")
        };
        self.attempts
            .lock()
            .unwrap()
            .push((label(*result, AttributeKey::LibertySchedulerResult), value));
    }

    fn record(&self, histogram: Histogram, value: f64, attrs: &[Attribute]) {
        let worker = label(attrs[0], AttributeKey::LibertyWorker);
        assert!(value.is_finite() && value >= 0.0);
        match (histogram, attrs) {
            (Histogram::WorkerPassDuration, [_, result]) => self
                .passes
                .lock()
                .unwrap()
                .push((worker, label(*result, AttributeKey::LibertyWorkerResult))),
            (Histogram::WorkerBackoff, [_]) => self
                .delays
                .lock()
                .unwrap()
                .push((worker, Duration::from_secs_f64(value))),
            _ => panic!("unexpected histogram: {histogram:?} {attrs:?}"),
        }
    }
}

impl Capture {
    pub(super) fn assert_attempts(&self, expected: &[(&str, u64)]) {
        assert_eq!(*self.attempts.lock().unwrap(), expected);
    }

    pub(super) fn assert_database_workers(&self) {
        let passes = self.passes.lock().unwrap();
        assert!(
            passes
                .iter()
                .any(|(worker, _)| *worker == WorkerKind::RELEASE_SCHEDULER.as_str())
        );
        assert!(
            passes
                .iter()
                .all(|(worker, _)| *worker != WorkerKind::BLOB_GC.as_str())
        );
    }
}

struct Scripted {
    steps: std::collections::VecDeque<Result<TickOutcome, &'static str>>,
    stop: watch::Sender<bool>,
}

impl PeriodicTask for Scripted {
    type Error = &'static str;
    fn kind(&self) -> WorkerKind {
        WorkerKind::DATASET_PURGE
    }
    fn period(&self) -> Duration {
        Duration::from_secs(60)
    }
    fn tick(&mut self) -> impl Future<Output = Result<TickOutcome, Self::Error>> + Send {
        let result = self.steps.pop_front().unwrap();
        if self.steps.is_empty() {
            self.stop.send(true).unwrap();
        }
        std::future::ready(result)
    }
}

#[tokio::test]
async fn each_pass_records_once_and_more_work_resets_backoff() {
    let (stop, rx) = watch::channel(false);
    let task = Scripted {
        stop,
        steps: [
            Err("one"),
            Err("two"),
            Ok(TickOutcome::MoreWork),
            Err("three"),
            Ok(TickOutcome::Idle),
        ]
        .into(),
    };
    let worker = task.kind().as_str();
    let capture = Arc::new(Capture::default());
    let delay = Duration::from_millis(1);
    let run = run_periodic_with_backoff(
        task,
        Backoff::doubling(delay, Duration::from_secs(30)).retry(),
        ShutdownSignal::new(rx),
        Some(WorkerMetrics::new(capture.clone())),
    );
    tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .unwrap();
    assert_eq!(
        *capture.passes.lock().unwrap(),
        ["error", "error", "more_work", "error", "completed"].map(|status| (worker, status))
    );
    assert_eq!(
        *capture.delays.lock().unwrap(),
        [delay, delay * 2, delay].map(|duration| (worker, duration))
    );
}

#[test]
fn report_counts_only_nonzero_attempts_and_keeps_stale_cleanup_separate() {
    let capture = Arc::new(Capture::default());
    let metrics = WorkerMetrics::new(capture.clone());
    metrics.attempts(&ReleaseSchedulerReport::default());
    metrics.attempts(&ReleaseSchedulerReport {
        claimed: 6,
        published: 3,
        failed: 1,
        cleaned: 2,
        has_more: true,
    });
    capture.assert_attempts(&[("published", 3), ("failed", 1), ("cleaned", 2)]);
}

#[tokio::test]
async fn shutdown_during_a_failed_pass_records_the_failure_without_scheduling_a_retry() {
    let (stop, rx) = watch::channel(false);
    let task = Scripted {
        stop,
        steps: [Err("last")].into(),
    };
    let worker = task.kind().as_str();
    let capture = Arc::new(Capture::default());
    run_periodic(
        task,
        ShutdownSignal::new(rx),
        Some(WorkerMetrics::new(capture.clone())),
    )
    .await;
    assert_eq!(*capture.passes.lock().unwrap(), [(worker, "error")]);
    assert!(capture.delays.lock().unwrap().is_empty());
}
