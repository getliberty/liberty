//! A caller's trace: its sampled flag is capped at the root ratio unless
//! honoured on purpose, a malformed `traceparent` starts a new trace, a
//! request span below the filter is not an error, and `inject` writes the
//! context `continue_trace` reads.

use http::{HeaderMap, StatusCode};
use liberty_api::telemetry::Propagation as _;
use liberty_core::Limits;
use opentelemetry::Context;
use opentelemetry::propagation::TextMapPropagator as _;
use opentelemetry::trace::{
    SpanContext, SpanId, SpanKind, TraceContextExt as _, TraceFlags, TraceId, TraceState,
};
use opentelemetry_http::HeaderExtractor;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SamplingDecision, SdkTracerProvider, ShouldSample as _};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use super::super::logs::LogFormat;
use super::super::traces::{self, W3cPropagation};
use super::receiver::{Collector, DecodedExports as _};
use super::{export, observe, subscriber};
use crate::config::{RemoteSampled, TraceSampling};

/// How many of 1,000 spans with a remote parent flagged `flags` the
/// sampler of `args` samples.
fn sampled_of_1000(args: &[&str], flags: TraceFlags) -> usize {
    let sampling: TraceSampling =
        export(&[&["--otlp-endpoint", "http://127.0.0.1:1"], args].concat()).sampling;
    let sampler = traces::sampler(sampling);
    // splitmix64: spread trace ids, deterministically.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..1000)
        .filter(|_| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let trace_id = TraceId::from(u128::from(z ^ (z >> 31)) << 64 | u128::from(z));
            let caller = SpanContext::new(
                trace_id,
                SpanId::from(1),
                flags,
                true,
                TraceState::default(),
            );
            let parent = Context::new().with_remote_span_context(caller);
            let result = sampler.should_sample(
                Some(&parent),
                trace_id,
                "request",
                &SpanKind::Server,
                &[],
                &[],
            );
            result.decision == SamplingDecision::RecordAndSample
        })
        .count()
}

#[test]
fn a_callers_sampled_flag_is_capped_at_the_root_ratio() {
    let capped = sampled_of_1000(&[], TraceFlags::SAMPLED);
    assert!(
        (20..=90).contains(&capped),
        "{capped} of 1000 at ratio 0.05"
    );
    let honoured = sampled_of_1000(
        &["--traces-remote-sampled", "honoured"],
        TraceFlags::SAMPLED,
    );
    assert_eq!(honoured, 1000);
    // A caller's "not sampled" is followed either way: it costs nothing.
    assert_eq!(sampled_of_1000(&[], TraceFlags::NOT_SAMPLED), 0);
    assert_eq!(
        export(&["--otlp-endpoint", "http://127.0.0.1:1"])
            .sampling
            .remote_sampled,
        RemoteSampled::Capped
    );
}

#[tokio::test]
async fn malformed_traceparent_starts_a_new_trace() {
    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&["--otlp-endpoint", &url, "--traces-sampler", "always_on"]);
    let (observed, guard) = observe(&export, Limits::DEFAULT.telemetry, "info").await;
    let response = observed
        .server
        .request(
            "GET",
            "localhost",
            "/health",
            &[("traceparent", "00-not-a-trace-01")],
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    observed.server.shutdown().await;
    drop(guard);
    assert!(observed.pipeline.shutdown().await.is_clean());
    let spans = collector.spans();
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert!(spans[0].parent_span_id.is_empty(), "{spans:?}");
    assert!(
        collector.log_records().is_empty(),
        "{:?}",
        collector.log_records()
    );
}

#[tokio::test]
async fn request_span_below_filter_is_not_an_error() {
    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&[
        "--otlp-endpoint",
        &url,
        "--traces-remote-sampled",
        "honoured",
    ]);
    let (observed, guard) = observe(&export, Limits::DEFAULT.telemetry, "warn").await;
    let sampled = "00-4bf92f3577b34da6a3ce929d0e0e4736-53995c3f42cd8ad8-01";
    let response = observed
        .server
        .request("GET", "localhost", "/health", &[("traceparent", sampled)])
        .await;
    assert_eq!(response.status, StatusCode::OK);
    observed.server.shutdown().await;
    drop(guard);
    assert!(observed.pipeline.shutdown().await.is_clean());
    assert_eq!(collector.spans().len(), 0, "{:?}", collector.spans());
    // No "cannot continue the caller's trace" error was logged.
    assert!(
        collector.log_records().is_empty(),
        "{:?}",
        collector.log_records()
    );
}

#[test]
fn inject_writes_the_context_continue_trace_reads() {
    let tracers = SdkTracerProvider::builder()
        .with_sampler(Sampler::AlwaysOn)
        .build();
    let (dispatch, _) = subscriber(LogFormat::Text, "info", vec![traces::layer(&tracers)]);
    tracing::dispatcher::with_default(&dispatch, || {
        let propagation = W3cPropagation::default();
        let outgoing = tracing::info_span!("outgoing");
        let mut headers = HeaderMap::new();
        propagation.inject(&outgoing, &mut headers);
        let sent = TraceContextPropagator::new().extract(&HeaderExtractor(&headers));
        let ours = outgoing.context().span().span_context().clone();
        assert!(ours.is_valid());
        assert_eq!(sent.span().span_context().trace_id(), ours.trace_id());
        assert_eq!(sent.span().span_context().span_id(), ours.span_id());

        let incoming = tracing::info_span!("incoming");
        propagation.continue_trace(&headers, &incoming);
        assert_eq!(
            incoming.context().span().span_context().trace_id(),
            ours.trace_id()
        );
    });
}
