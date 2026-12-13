//! Spans: the three signals reach one collector, the caller's sampled
//! `traceparent` is followed while root spans are sampled by ratio, the
//! tuned layer exports a span's fields and nothing else, and a collector
//! that never answers does not slow requests.

use std::fmt::Write as _;
use std::thread;
use std::time::Duration;

use http::StatusCode;
use liberty_core::telemetry::Counter;
use liberty_core::{Limits, TelemetryLimits};
use liberty_testkit::spawn_server;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};

use super::super::logs::LogFormat;
use super::super::traces;
use super::receiver::{Collector, DecodedExports as _, keys, string};
use super::{export, observe, start, subscriber};

/// A caller's trace and span, as hex.
pub(super) const CALLER_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
pub(super) const CALLER_SPAN: &str = "53995c3f42cd8ad8";

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").unwrap();
        hex
    })
}

#[tokio::test]
async fn spans_metrics_and_logs_reach_the_receiver() {
    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&["--otlp-endpoint", &url, "--traces-sampler", "always_on"]);
    let (telemetry, pipeline) = start(Some(&export), Limits::DEFAULT.telemetry).unwrap();
    telemetry.recorder().add(Counter::TenantOverflow, 1, &[]);
    // `debug` for Liberty: a health check on an unknown host logs one of
    // our events inside the request span.
    let (dispatch, _) = subscriber(LogFormat::Json, "info,liberty=debug", pipeline.layers());
    let guard = tracing::dispatcher::set_default(&dispatch);
    let state = liberty_testkit::offline_builder()
        .telemetry(telemetry)
        .build()
        .unwrap();
    let server = spawn_server(state).await;
    assert_eq!(
        server.get("unknown.example", "/health").await.status,
        StatusCode::OK
    );
    server.shutdown().await;
    drop(guard);
    let report = pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");

    let spans = collector.spans();
    let request = spans
        .iter()
        .find(|span| span.name == "GET /health")
        .unwrap();
    assert!(
        collector
            .metric_names()
            .contains(&"liberty.tenant.overflow".to_owned())
    );
    // The request's event is a record of the request's trace.
    let records = collector.log_records();
    assert!(
        records
            .iter()
            .any(|record| record.trace_id == request.trace_id),
        "{records:?}"
    );
    for resource in collector.span_resources() {
        assert_eq!(
            keys(&resource),
            ["service.instance.id", "service.name", "service.version"]
        );
        assert_eq!(string(&resource, "service.name"), Some("liberty-test"));
    }
    for exported in collector.exports() {
        let protobuf = "content-type: application/x-protobuf".to_owned();
        assert!(exported.headers.contains(&protobuf), "{exported:?}");
    }
}

#[tokio::test]
async fn sampled_parent_is_honoured() {
    let collector = Collector::answering();
    let url = collector.url();
    // A ratio of 0: no root span is sampled, so only the caller's decision
    // can export one.
    let export = export(&[
        "--otlp-endpoint",
        &url,
        "--traces-sampler-arg",
        "0",
        "--traces-remote-sampled",
        "honoured",
    ]);
    let (observed, guard) = observe(&export, Limits::DEFAULT.telemetry, "info").await;
    let sampled = format!("00-{CALLER_TRACE}-{CALLER_SPAN}-01");
    let unsampled = format!("00-{}-{CALLER_SPAN}-00", "a".repeat(32));
    for headers in [
        &[("traceparent", sampled.as_str())][..],
        &[("traceparent", unsampled.as_str())],
        &[],
    ] {
        let response = observed
            .server
            .request("GET", "localhost", "/health", headers)
            .await;
        assert_eq!(response.status, StatusCode::OK);
    }
    observed.server.shutdown().await;
    drop(guard);
    let report = observed.pipeline.shutdown().await;
    assert!(report.is_clean(), "{report:?}");

    let spans = collector.spans();
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(hex(&spans[0].trace_id), CALLER_TRACE);
    assert_eq!(hex(&spans[0].parent_span_id), CALLER_SPAN);
}

/// The layer exports Liberty's spans only: a library's span carries
/// fields no allowlist governs (H1).
#[test]
fn tuned_layer_exports_our_spans_with_their_fields_only() {
    let exporter = InMemorySpanExporter::default();
    let tracers = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let (dispatch, _) = subscriber(LogFormat::Text, "info", vec![traces::layer(&tracers)]);
    tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!("stage", liberty.gate = "requests");
        span.in_scope(|| tracing::info!(liberty.outcome = "ok", "inside the stage"));
        tracing::info_span!(target: "sqlx::query", "library", db.statement = "SELECT canary")
            .in_scope(|| {});
    });
    tracers.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(spans.len(), 1, "{spans:?}");
    let keys: Vec<_> = spans[0]
        .attributes
        .iter()
        .map(|kv| kv.key.as_str())
        .collect();
    assert_eq!(keys, ["liberty.gate"], "{spans:?}");
    assert!(spans[0].events.events.is_empty(), "{spans:?}");
}

/// A request never waits for an export. The collector reads the export and
/// never answers it, so the export ends only when the collector is
/// released: a request that waited for it could not finish before then.
/// No latencies are compared: a server with telemetry does more work per
/// request than one without, and on a loaded machine that difference
/// exceeds any bound worth asserting.
#[tokio::test]
async fn unreachable_collector_does_not_slow_requests() {
    // Far longer than the requests take, so only the release ends the
    // export.
    let limits = TelemetryLimits {
        export_timeout: Duration::from_secs(120),
        shutdown_deadline: Duration::from_secs(121),
        ..Limits::DEFAULT.telemetry
    };
    let hole = Collector::black_hole();
    let url = hole.url();
    let export = export(&["--otlp-endpoint", &url, "--traces-sampler", "always_on"]);
    let (observed, guard) = observe(&export, limits, "info").await;
    // A pending span, so the flush below sends an export that hangs.
    tracing::info_span!("pending").in_scope(|| {});
    let tracers = observed.pipeline.tracers.clone().unwrap();
    let flush = thread::spawn(move || tracers.force_flush());
    hole.arrived("/v1/traces", Duration::from_secs(30)).await;
    for _ in 0..200 {
        assert_eq!(
            observed.server.get("localhost", "/health").await.status,
            StatusCode::OK
        );
    }
    assert!(
        !flush.is_finished(),
        "the export ended before the requests did: they may have waited for it"
    );
    drop(guard);
    hole.release();
    let flushed = flush.join().unwrap();
    assert!(flushed.is_err(), "an unanswered export cannot succeed");
    observed.server.shutdown().await;
    let report = observed.pipeline.shutdown().await;
    assert!(!report.is_clean(), "{report:?}");
}
