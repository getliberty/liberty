//! Bounded database worker observations via the existing recorder.
//! Histogram counts give the pass and retry totals. No tenant keys, error
//! text, job, hook or message ids are recorded; a webhook attempt records
//! its duration and closed result, and a delivered message its lag.

use std::sync::Arc;
use std::time::Duration;

use liberty_api::telemetry::{Attribute, AttributeValue, Recorder, record_delivery_lag};
use liberty_core::Timestamp;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_store::{FailureReason, NextState, ReleaseSchedulerReport};

use super::{TickOutcome, WorkerKind};

#[derive(Clone)]
pub(crate) struct WorkerMetrics(Arc<dyn Recorder>);

impl WorkerMetrics {
    pub(crate) fn new(recorder: Arc<dyn Recorder>) -> Self {
        Self(recorder)
    }

    pub(super) fn pass<E>(
        &self,
        kind: WorkerKind,
        elapsed: Duration,
        result: &Result<TickOutcome, E>,
    ) {
        // The runner owns and reports the error. Only its class belongs here.
        let outcome = if let Ok(outcome) = result {
            match outcome {
                TickOutcome::Idle => "completed",
                TickOutcome::MoreWork => "more_work",
            }
        } else {
            "error"
        };
        let result = Attribute {
            key: AttributeKey::LibertyWorkerResult,
            value: AttributeValue::Static(outcome),
        };
        self.0.record(
            Histogram::WorkerPassDuration,
            elapsed.as_secs_f64(),
            &[worker(kind), result],
        );
    }

    pub(super) fn backoff(&self, kind: WorkerKind, delay: Duration) {
        self.0.record(
            Histogram::WorkerBackoff,
            delay.as_secs_f64(),
            &[worker(kind)],
        );
    }

    /// The report only exists when the batch ran to completion. A failed
    /// job can occur in an otherwise successful pass.
    pub(super) fn attempts(&self, report: &ReleaseSchedulerReport) {
        let ReleaseSchedulerReport {
            published,
            failed,
            cleaned,
            claimed: _,
            has_more: _,
        } = *report;
        for (result, count) in [
            ("published", published),
            ("failed", failed),
            ("cleaned", cleaned),
        ] {
            if count > 0 {
                let attribute = Attribute {
                    key: AttributeKey::LibertySchedulerResult,
                    value: AttributeValue::Static(result),
                };
                self.0.add(Counter::ReleaseAttempts, count, &[attribute]);
            }
        }
    }
}

impl WorkerMetrics {
    /// Terminal outcome shared with the historical series selector.
    pub(crate) const WEBHOOK_FAILED: &str = "failed";

    /// One webhook attempt of `elapsed` that failed for `failure` (`None`:
    /// delivered) and moved its message to `next`; a delivered message
    /// also records its lag from `committed_at`, its transaction's commit.
    pub(super) fn webhook_attempt(
        &self,
        elapsed: Duration,
        failure: Option<FailureReason>,
        next: NextState,
        committed_at: Timestamp,
    ) {
        let result = match next {
            NextState::Delivered => "delivered",
            NextState::Retry(_) => "retry",
            NextState::Failed | NextState::Canceled => Self::WEBHOOK_FAILED,
        };
        let result = Attribute {
            key: AttributeKey::LibertyWebhookResult,
            value: AttributeValue::Static(result),
        };
        let seconds = elapsed.as_secs_f64();
        let histogram = Histogram::WebhookAttemptDuration;
        match failure {
            Some(reason) => {
                let error = Attribute {
                    key: AttributeKey::ErrorType,
                    value: AttributeValue::Static(reason.as_str()),
                };
                self.0.record(histogram, seconds, &[result, error]);
            }
            None => self.0.record(histogram, seconds, &[result]),
        }
        if next == NextState::Delivered {
            let lag = Histogram::WebhookDeliveryLag;
            record_delivery_lag(self.0.as_ref(), lag, committed_at);
        }
    }
}

fn worker(kind: WorkerKind) -> Attribute {
    Attribute {
        key: AttributeKey::LibertyWorker,
        value: AttributeValue::Static(kind.as_str()),
    }
}
