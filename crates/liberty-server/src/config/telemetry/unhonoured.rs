//! [`UNHONOURED`]: the OpenTelemetry variables `opentelemetry-otlp` and
//! `opentelemetry_sdk` 0.33 read on their own, past our flags, and that we
//! do not honour. Each one set refuses startup, saying what to use
//! instead: a variable the SDK would read behind our checks (headers),
//! or that we override in code and would otherwise ignore without a word
//! (protocol, timeout, interval, batching, span limits), is a
//! configuration the operator believes in and does not get.
//!
//! The list is every variable the 0.33 OTLP/HTTP exporters, the periodic
//! metric reader, the batch span and log processors, the tracer
//! provider's configuration and the resource builder read, except those a
//! flag honours (the endpoints, `OTEL_EXPORTER_OTLP_HEADERS`,
//! `OTEL_SERVICE_NAME`, `OTEL_TRACES_SAMPLER{,_ARG}`) and the `*_INSECURE`
//! ones (read only with the gRPC feature, which we do not build); plus
//! `OTEL_PROPAGATORS`, which the SDK leaves to the application: we
//! propagate W3C trace context only.
//!
//! Per-signal endpoints are honoured as the OTLP exporter spec says (a URL
//! used as given); per-signal headers are not: every signal sends
//! `--otlp-headers`.

use std::fmt;

/// A variable we refuse, and what to use instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unhonoured {
    /// The variable's name.
    pub(crate) variable: &'static str,
    /// What to use instead.
    pub(crate) instead: Instead,
}

/// What an operator should use instead of an [`Unhonoured`] variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Instead {
    /// The flag (and its variable) that covers it.
    Flag(&'static str),
    /// Nothing: Liberty fixes the setting; why.
    Fixed(&'static str),
}

impl fmt::Display for Instead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Flag(flag) => write!(f, "use {flag} instead"),
            Self::Fixed(why) => f.write_str(why),
        }
    }
}

const HEADERS: Instead =
    Instead::Flag("--otlp-headers (OTEL_EXPORTER_OTLP_HEADERS), which every signal sends");
const PROTOCOL: Instead = Instead::Fixed("Liberty exports OTLP over HTTP with protobuf only");
const COMPRESSION: Instead = Instead::Fixed("Liberty sends exports uncompressed");
const TIMEOUT: Instead =
    Instead::Fixed("Liberty fixes the export timeout below its shutdown deadline");
const TEMPORALITY: Instead =
    Instead::Fixed("Liberty exports cumulative metrics, the temporality Prometheus ingests");
const INTERVAL: Instead = Instead::Fixed("Liberty fixes the metric export interval");
const BATCHING: Instead =
    Instead::Fixed("Liberty fixes the batch size, queue and delay of span and log export");
const SPAN_LIMITS: Instead = Instead::Fixed("Liberty keeps the OpenTelemetry default span limits");
const PROPAGATORS: Instead = Instead::Fixed("Liberty propagates W3C trace context only");
const RESOURCE: Instead = Instead::Flag(
    "--service-name (OTEL_SERVICE_NAME); no other resource attribute is configurable",
);

const fn row(variable: &'static str, instead: Instead) -> Unhonoured {
    Unhonoured { variable, instead }
}

/// Every variable refused: the exporter's, in the order its spec lists
/// them, then the SDK's.
pub(crate) const UNHONOURED: &[Unhonoured] = &[
    row("OTEL_EXPORTER_OTLP_TRACES_HEADERS", HEADERS),
    row("OTEL_EXPORTER_OTLP_METRICS_HEADERS", HEADERS),
    row("OTEL_EXPORTER_OTLP_LOGS_HEADERS", HEADERS),
    row("OTEL_EXPORTER_OTLP_PROTOCOL", PROTOCOL),
    row("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", PROTOCOL),
    row("OTEL_EXPORTER_OTLP_METRICS_PROTOCOL", PROTOCOL),
    row("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL", PROTOCOL),
    row("OTEL_EXPORTER_OTLP_COMPRESSION", COMPRESSION),
    row("OTEL_EXPORTER_OTLP_TRACES_COMPRESSION", COMPRESSION),
    row("OTEL_EXPORTER_OTLP_METRICS_COMPRESSION", COMPRESSION),
    row("OTEL_EXPORTER_OTLP_LOGS_COMPRESSION", COMPRESSION),
    row("OTEL_EXPORTER_OTLP_TIMEOUT", TIMEOUT),
    row("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", TIMEOUT),
    row("OTEL_EXPORTER_OTLP_METRICS_TIMEOUT", TIMEOUT),
    row("OTEL_EXPORTER_OTLP_LOGS_TIMEOUT", TIMEOUT),
    row(
        "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
        TEMPORALITY,
    ),
    row("OTEL_METRIC_EXPORT_INTERVAL", INTERVAL),
    row("OTEL_METRIC_EXPORT_TIMEOUT", TIMEOUT),
    row("OTEL_RESOURCE_ATTRIBUTES", RESOURCE),
    row("OTEL_BSP_SCHEDULE_DELAY", BATCHING),
    row("OTEL_BSP_EXPORT_TIMEOUT", TIMEOUT),
    row("OTEL_BSP_MAX_QUEUE_SIZE", BATCHING),
    row("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", BATCHING),
    row("OTEL_BSP_MAX_CONCURRENT_EXPORTS", BATCHING),
    row("OTEL_BLRP_SCHEDULE_DELAY", BATCHING),
    row("OTEL_BLRP_EXPORT_TIMEOUT", TIMEOUT),
    row("OTEL_BLRP_MAX_QUEUE_SIZE", BATCHING),
    row("OTEL_BLRP_MAX_EXPORT_BATCH_SIZE", BATCHING),
    row("OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT", SPAN_LIMITS),
    row("OTEL_SPAN_EVENT_COUNT_LIMIT", SPAN_LIMITS),
    row("OTEL_SPAN_LINK_COUNT_LIMIT", SPAN_LIMITS),
    row("OTEL_PROPAGATORS", PROPAGATORS),
];
