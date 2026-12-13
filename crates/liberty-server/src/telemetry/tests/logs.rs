//! Log lines and records: a line written inside a span names its trace
//! and span, sampled or not; the bridge exports an event's allowlisted
//! fields and nothing else, and never the SDK's own events; the default
//! filter.

use opentelemetry::logs::AnyValue;
use opentelemetry::trace::TraceContextExt as _;
use opentelemetry_sdk::logs::{InMemoryLogExporter, SdkLoggerProvider};
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use super::super::logs::WarnLimit;
use super::super::logs::{self, LogFormat, Logging};
use super::super::traces;
use super::subscriber;
use liberty_core::Limits;
use liberty_testkit::canary::{self, CANARY};

/// Writes one error line inside a span and one outside, in `format`, with
/// spans never sampled; returns the lines and the span's ids as hex.
fn lines_in_and_out_of_a_span(format: LogFormat) -> (Vec<String>, String, String) {
    let tracers = SdkTracerProvider::builder()
        .with_sampler(Sampler::AlwaysOff)
        .build();
    let (dispatch, lines) = subscriber(format, "info", vec![traces::layer(&tracers)]);
    let ids = tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!("request");
        let ids = span.in_scope(|| {
            tracing::error!("inside");
            let context = span.context();
            let span = context.span();
            let ids = span.span_context();
            (ids.trace_id().to_string(), ids.span_id().to_string())
        });
        tracing::error!("outside");
        ids
    });
    (lines.lines(), ids.0, ids.1)
}

#[test]
fn json_error_line_carries_trace_and_span_id() {
    let (lines, trace_id, span_id) = lines_in_and_out_of_a_span(LogFormat::Json);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let inside: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(inside["trace_id"], trace_id.as_str(), "{inside}");
    assert_eq!(inside["span_id"], span_id.as_str(), "{inside}");
    assert_eq!(inside["fields"]["message"], "inside", "{inside}");
    assert_eq!(trace_id.len(), 32);
    let outside: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
    assert!(outside.get("trace_id").is_none(), "{outside}");
}

#[test]
fn text_line_ends_with_trace_and_span_id() {
    let (lines, trace_id, span_id) = lines_in_and_out_of_a_span(LogFormat::Text);
    assert!(
        lines[0].ends_with(&format!("inside trace_id={trace_id} span_id={span_id}")),
        "{lines:?}"
    );
    assert!(lines[1].ends_with("outside"), "{lines:?}");
}

/// Only Liberty's own events become records: a library's call site (the
/// SDK's export warnings, sqlx's statement log with its SQL text) is not
/// ours to allowlist (H1).
#[test]
fn log_bridge_exports_liberty_events_only() {
    let exporter = InMemoryLogExporter::default();
    let loggers = SdkLoggerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let (dispatch, lines) = subscriber(LogFormat::Text, "info", vec![logs::bridge(&loggers)]);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::warn!(target: "opentelemetry_sdk", "the SDK's own warning");
        tracing::warn!(target: "sqlx::query", { db.statement = "SELECT canary" }, "slow statement");
        tracing::warn!(target: "liberty_api", { liberty.gate = "requests" }, "ours");
    });
    let records = exporter.get_emitted_logs().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0].record;
    assert_eq!(record.body(), Some(&AnyValue::from("ours")));
    let keys: Vec<_> = record
        .attributes_iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(keys, ["liberty.gate"], "{record:?}");
    // Stdout keeps the SDK's warning, where an export failure shows.
    let lines = lines.lines();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("the SDK's own warning")),
        "{lines:?}"
    );
}

/// Only catalog keys leave the process (security; audit row
/// `cross/log-fields-unlisted`): a bare field, an unlisted attribute-form
/// key and an error value (the bridge's `exception.message`) stay on the
/// local line, so a PostgreSQL message quoting stored content is never
/// exported, while its `error.type` is.
#[test]
fn log_bridge_exports_listed_keys_only() {
    let exporter = InMemoryLogExporter::default();
    let loggers = SdkLoggerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let (dispatch, lines) = subscriber(LogFormat::Json, "info", vec![logs::bridge(&loggers)]);
    tracing::dispatcher::with_default(&dispatch, || {
        let error = std::io::Error::other(format!("invalid input syntax: \"{CANARY}\""));
        tracing::error!(
            liberty.worker = "blob_gc",
            error.type = "22P02",
            %error,
            dataset = CANARY,
            user.email = CANARY,
            cause = &error as &(dyn std::error::Error + 'static),
            "the pass failed"
        );
    });
    let records = exporter.get_emitted_logs().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0].record;
    let keys: Vec<_> = record
        .attributes_iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(keys, ["liberty.worker", "error.type"], "{record:?}");
    assert_eq!(record.body(), Some(&AnyValue::from("the pass failed")));
    canary::assert_absent("exported log record", &format!("{records:?}"));
    // The local line keeps every field for the operator.
    let lines = lines.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    for field in [
        "\"error\"",
        "\"dataset\"",
        "\"user.email\"",
        "\"cause\"",
        CANARY,
    ] {
        assert!(lines[0].contains(field), "{field} missing from {lines:?}");
    }
}

#[test]
fn the_default_filter_is_info_for_liberty_and_warn_elsewhere() {
    let logging = Logging::new(LogFormat::Text, None).unwrap();
    let lines = super::Lines::default();
    let writer = lines.clone();
    let limit = WarnLimit::new(Limits::DEFAULT.telemetry, None);
    let subscriber = logging.subscriber(Vec::new(), limit, move || writer.clone(), false);
    let dispatch = tracing::Dispatch::new(subscriber);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info!(target: "liberty_api::serve", "ours at info");
        tracing::info!(target: "hyper::proto", "a library at info");
        tracing::warn!(target: "hyper::proto", "a library at warn");
    });
    let lines = lines.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("ours at info") && lines[1].contains("a library at warn"));
}

/// A process serving MCP holds `rmcp` at its ceiling whatever `RUST_LOG`
/// says (audit row `mcp/rmcp-debug-logs-arguments`): rmcp's events (tool
/// arguments at `debug` and `trace`, peer text at `info`, errors) never
/// reach a line, while Liberty's own still do at the level asked for.
#[test]
fn no_rust_log_lets_an_rmcp_event_past_the_mcp_ceiling() {
    use tracing_subscriber::layer::SubscriberExt as _;

    for rust_log in ["trace", "rmcp=trace", "info,rmcp::service=trace"] {
        let logging = Logging::new(LogFormat::Text, Some(rust_log.into())).unwrap();
        let lines = super::Lines::default();
        let writer = lines.clone();
        let limit = WarnLimit::new(Limits::DEFAULT.telemetry, None);
        let subscriber = logging
            .subscriber(Vec::new(), limit, move || writer.clone(), false)
            .with(logs::mcp_ceiling().unwrap());
        let dispatch = tracing::Dispatch::new(subscriber);
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::trace!(target: "rmcp::service", arguments = CANARY, "new event");
            tracing::debug!(target: "rmcp::service", arguments = CANARY, "received request");
            tracing::info!(target: "rmcp::service", peer_info = CANARY, "initialized");
            tracing::error!(target: "rmcp::transport", error = CANARY, "transport error");
            tracing::info!(target: "liberty_server::mcp", "ours at info");
        });
        let lines = lines.lines();
        assert!(
            !lines.iter().any(|line| line.contains(CANARY)),
            "RUST_LOG={rust_log}: {lines:?}"
        );
        let ours = lines.iter().any(|line| line.contains("ours at info"));
        assert_eq!(
            ours,
            rust_log != "rmcp=trace",
            "RUST_LOG={rust_log}: {lines:?}"
        );
    }
}

#[test]
fn an_invalid_rust_log_is_refused() {
    assert!(Logging::new(LogFormat::Text, Some("liberty=loud".into())).is_err());
}

/// With logs exported but not traces there is no OpenTelemetry context:
/// neither the line nor the record carries ids (a recorded deviation from
/// plan §4; `log_line`'s header says why).
#[test]
fn logs_without_traces_carry_no_ids() {
    let exporter = InMemoryLogExporter::default();
    let loggers = SdkLoggerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let (dispatch, lines) = subscriber(LogFormat::Json, "info", vec![logs::bridge(&loggers)]);
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info_span!("request").in_scope(|| tracing::warn!("inside"));
    });
    let records = exporter.get_emitted_logs().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(records[0].record.trace_context().is_none(), "{records:?}");
    let lines = lines.lines();
    assert!(!lines[0].contains("trace_id"), "{lines:?}");
}
