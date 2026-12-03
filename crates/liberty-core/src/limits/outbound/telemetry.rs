//! [`TelemetryLimits`]: how many tenants telemetry names, how often and
//! in which batches it is exported, and how long an export may take.

use std::time::Duration;

/// Bounds of the telemetry pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TelemetryLimits {
    /// (project, dataset) pairs admitted as metric attributes per process;
    /// a success from a further pair records as `_overflow` (plan
    /// 2026-12-04-observability §3). Bounds the series an agency's many
    /// tenants create: about 141k points at the cap, worst case.
    pub max_tenants: usize,
    /// How often metrics are collected and exported (the OpenTelemetry
    /// default; `OTEL_METRIC_EXPORT_INTERVAL` is refused, not read).
    pub export_interval: Duration,
    /// The longest one OTLP export request may take, connect to last byte.
    /// Below [`shutdown_deadline`](Self::shutdown_deadline), so the final
    /// export of a shutdown ends before the shutdown gives up on it.
    pub export_timeout: Duration,
    /// The longest one provider's final flush may take (the SDK's own
    /// shutdown timeout): above [`export_timeout`](Self::export_timeout),
    /// below [`shutdown_deadline`](Self::shutdown_deadline), so a slow
    /// flush ends in the SDK's typed timeout, not in the outer deadline.
    pub flush_deadline: Duration,
    /// The longest `serve` waits, after the listener closed, for every
    /// telemetry provider to flush and shut down (together, not one after
    /// the other).
    pub shutdown_deadline: Duration,
    /// Spans, and separately log records, waiting for export; past it new
    /// ones are dropped (the SDK warns), so a slow collector bounds memory
    /// instead of growing it (the OpenTelemetry default).
    pub export_queue: usize,
    /// The most spans or log records one export sends (the OpenTelemetry
    /// default).
    pub export_batch: usize,
    /// How long a span or log record waits for its batch to fill before it
    /// is exported anyway: how stale a dashboard is at low traffic.
    pub export_delay: Duration,
    /// `warn` and `error` events one call site may write per
    /// [`warn_window`](Self::warn_window); the rest are counted on
    /// `liberty.log.suppressed`, so an overload that sheds every request
    /// writes a few lines, not one per request.
    pub warn_burst: u32,
    /// The window of [`warn_burst`](Self::warn_burst).
    pub warn_window: Duration,
    /// Log lines waiting for stdout; past it new lines are dropped and
    /// counted on `liberty.log.dropped`, so a slow log pipe never blocks a
    /// request (about 2 MB at 256 bytes a line).
    pub log_lines_buffered: usize,
}

impl TelemetryLimits {
    /// The defaults (`Limits::DEFAULT.telemetry`).
    pub const DEFAULT: Self = Self {
        max_tenants: 1024,
        export_interval: Duration::from_secs(60),
        export_timeout: Duration::from_secs(4),
        flush_deadline: Duration::from_millis(4500),
        shutdown_deadline: Duration::from_secs(5),
        export_queue: 2048,
        export_batch: 512,
        export_delay: Duration::from_secs(1),
        warn_burst: 10,
        warn_window: Duration::from_secs(10),
        log_lines_buffered: 8192,
    };
}

#[cfg(test)]
mod tests {
    use super::TelemetryLimits;

    #[test]
    fn an_export_ends_before_its_flush_and_a_flush_before_the_shutdown_deadline() {
        let limits = TelemetryLimits::DEFAULT;
        assert!(limits.export_timeout < limits.flush_deadline);
        assert!(limits.flush_deadline < limits.shutdown_deadline);
    }
}
