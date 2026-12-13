//! `Pipeline::shutdown` and its [`ShutdownReport`].
//!
//! Shutdown is explicit, on `serve`'s shutdown path and never in `Drop`
//! (spike §3): every provider shuts down at once, each on a blocking
//! thread, under one deadline (`TelemetryLimits::shutdown_deadline`). Each
//! provider's own timeout (`flush_deadline`) is below it and the HTTP
//! client's below that, so a slow flush ends in the SDK's typed timeout
//! (a failure) rather than racing the outer deadline (unfinished), and a
//! black-holed collector costs one deadline, not one per signal. A failed shutdown is logged at
//! `error` and leaves the exit status alone: the SDK must not crash the
//! application (OpenTelemetry error-handling principles; decision
//! `2026-12-04-observability-dependencies`).

use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use tokio::task::{JoinError, JoinSet};

use super::http_client::Deliveries;
use super::pipeline::Pipeline;
use crate::config::Signal;

/// How a shutdown went: a typed outcome `serve` reports, never an `Ok`
/// that hides undelivered telemetry.
#[derive(Debug, Default)]
pub(crate) struct ShutdownReport {
    /// Providers whose shutdown (the final flush) failed, by signal.
    pub(crate) failures: Vec<(Signal, ShutdownFailure)>,
    /// Providers still shutting down at the deadline.
    pub(crate) unfinished: Vec<Signal>,
    /// Every export over the process lifetime, by outcome (`None` without
    /// export).
    pub(crate) deliveries: Option<Deliveries>,
}

/// Why a provider's shutdown failed; formatted only when logged.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ShutdownFailure {
    /// The SDK failed the final flush (an export that failed or timed
    /// out) or refused the shutdown.
    #[error(transparent)]
    Sdk(OTelSdkError),
    /// The shutdown task panicked.
    #[error("the shutdown task panicked: {0}")]
    Panicked(JoinError),
}

impl ShutdownReport {
    /// Whether every provider stopped in time and every export of the
    /// process was delivered.
    pub(crate) fn is_clean(&self) -> bool {
        self.failures.is_empty()
            && self.unfinished.is_empty()
            && self
                .deliveries
                .is_none_or(|deliveries| deliveries.failed == 0)
    }

    /// Logs the outcome at `error` (the exporter's own warnings above say
    /// why): each signal whose final flush failed or ran out of time, then,
    /// separately, the exports that failed over the process lifetime.
    /// Without either, one `info` line when anything was exported.
    pub(crate) fn log(&self) {
        for (signal, failure) in &self.failures {
            tracing::error!(
                signal = signal.name(),
                %failure,
                "telemetry shutdown failed: the final flush of this signal may be lost"
            );
        }
        for signal in &self.unfinished {
            tracing::error!(
                signal = signal.name(),
                "telemetry still flushing at the shutdown deadline: the final flush of this signal is lost"
            );
        }
        let Some(Deliveries { delivered, failed }) = self.deliveries else {
            return;
        };
        let total = delivered + failed;
        if failed > 0 {
            tracing::error!(
                failed,
                total,
                "{failed} of {total} OTLP exports over the process lifetime failed; check the collector at --otlp-endpoint"
            );
        } else if self.is_clean() {
            tracing::info!(total, "telemetry flushed; every OTLP export was delivered");
        }
    }
}

/// One provider's shutdown, run on a blocking thread.
type Stop = Box<dyn FnOnce() -> OTelSdkResult + Send>;

impl Pipeline {
    /// Flushes and stops every provider, together, within the deadline.
    pub(crate) async fn shutdown(self) -> ShutdownReport {
        let deadline = self.deadline;
        let flush = self.flush_deadline;
        let mut stops: Vec<(Signal, Stop)> = Vec::with_capacity(Signal::ALL.len());
        if let Some(tracers) = self.tracers {
            stops.push((
                Signal::Traces,
                Box::new(move || tracers.shutdown_with_timeout(flush)),
            ));
        }
        if let Some(meters) = self.meters {
            stops.push((
                Signal::Metrics,
                Box::new(move || meters.shutdown_with_timeout(flush)),
            ));
        }
        if let Some(loggers) = self.loggers {
            stops.push((
                Signal::Logs,
                Box::new(move || loggers.shutdown_with_timeout(flush)),
            ));
        }
        let mut providers = JoinSet::new();
        // At most one task per signal: a list is the cheapest map.
        let mut running: Vec<_> = stops
            .into_iter()
            .map(|(signal, stop)| (providers.spawn_blocking(stop).id(), signal))
            .collect();
        let mut report = ShutdownReport::default();
        let all_stopped = tokio::time::timeout(deadline, async {
            while let Some(joined) = providers.join_next_with_id().await {
                let (id, failure) = match joined {
                    Ok((id, outcome)) => (id, outcome.err().map(ShutdownFailure::Sdk)),
                    Err(panicked) => (panicked.id(), Some(ShutdownFailure::Panicked(panicked))),
                };
                let at = running.iter().position(|(task, _)| *task == id);
                let signal = at.map(|at| running.swap_remove(at).1);
                if let (Some(signal), Some(failure)) = (signal, failure) {
                    report.failures.push((signal, failure));
                }
            }
        })
        .await;
        if all_stopped.is_err() {
            report.unfinished = running.into_iter().map(|(_, signal)| signal).collect();
        }
        report.deliveries = self.client.map(|client| client.deliveries());
        report
    }
}
