//! A failing case yields its trace, parented to the harness's `traceparent`;
//! a passing one leaves none.

use camino::Utf8Path;
use hyper::HeaderMap;
use liberty_api::telemetry::Propagation as _;
use liberty_otel::W3cPropagation;
use serde_json::Value;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use super::Capture;
use crate::expectations::Expectations;
use crate::report::{
    CaseId, CaseResult, CaseTrace, Outcome, RunInfo, Stage, SuiteId, TraceOutcome, evaluate,
    reports_dir, write_reports,
};

/// What the server does for one request: a request span that continues the
/// caller's trace, with one child that ends in an error.
fn serve(headers: &HeaderMap) {
    let request = tracing::info_span!(
        target: "liberty_api::request",
        "request",
        otel.name = "GET /v1/ping",
        otel.kind = "server",
        http.response.status_code = 500_i64,
        otel.status_code = "error",
    );
    W3cPropagation::default().continue_trace(headers, &request);
    request.in_scope(|| {
        let _store = tracing::info_span!(
            target: "liberty_store::pool",
            "store",
            otel.status_code = "error",
        )
        .entered();
    });
}

fn headers_of(traceparent: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("traceparent", traceparent.parse().unwrap());
    headers
}

fn failing(case: &CaseId, trace: Option<TraceOutcome>) -> CaseResult {
    CaseResult {
        trace,
        ..CaseResult::new(
            case.clone(),
            "deliberately failing",
            Outcome::Fail {
                expected: None,
                actual: None,
                diff: "deliberate".into(),
            },
        )
    }
}

#[test]
fn a_failing_case_writes_its_trace_parented_to_the_harness_traceparent() {
    let capture = Capture::new();
    let subscriber = Registry::default().with(capture.layer());
    let traceparent = capture.begin();
    tracing::subscriber::with_default(subscriber, || serve(&headers_of(&traceparent.header())));

    let case = CaseId::new(SuiteId::new("client-unit"), "deliberate-failure");
    let outcome = capture.finish(&traceparent, &case, false).unwrap();
    let TraceOutcome::Captured(trace) = &outcome else {
        panic!("the spans were captured: {outcome:?}");
    };
    assert_eq!(trace.trace_id.to_string(), traceparent.trace_id());
    // The error began in the store span, below the request span.
    assert_eq!(trace.errored.as_ref().unwrap().name, "store");

    let dir = tempfile::TempDir::new().unwrap();
    let reports = reports_dir(Utf8Path::from_path(dir.path()).unwrap());
    let results = [failing(&case, Some(outcome))];
    let report = evaluate(
        Stage::Contract,
        &results,
        &Expectations::default(),
        &std::collections::BTreeSet::new(),
    );
    write_reports(&reports, &RunInfo::default(), &[report]).unwrap();

    let file = reports.join(CaseTrace::file_name(&case));
    let otlp: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let spans = otlp["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap();
    assert_eq!(spans.len(), 2, "{otlp}");
    let root = spans.iter().find(|s| s["name"] == "GET /v1/ping").unwrap();
    assert_eq!(root["traceId"], traceparent.trace_id());
    assert_eq!(root["parentSpanId"], traceparent.span_id());
    let child = spans.iter().find(|s| s["name"] == "store").unwrap();
    assert_eq!(child["parentSpanId"], root["spanId"]);
    assert_eq!(root["status"]["code"], 2);
}

#[test]
fn a_passing_case_leaves_no_spans_behind() {
    let capture = Capture::new();
    let subscriber = Registry::default().with(capture.layer());
    let traceparent = capture.begin();
    tracing::subscriber::with_default(subscriber, || serve(&headers_of(&traceparent.header())));
    let case = CaseId::new(SuiteId::new("client-unit"), "fine");
    assert!(capture.finish(&traceparent, &case, true).is_none());
    assert_eq!(capture.kept(), 0);
    // Finished already: the failure now has nothing, and says so.
    assert!(matches!(
        capture.finish(&traceparent, &case, false),
        Some(TraceOutcome::NoSpans { .. })
    ));
}

#[test]
fn a_failure_the_server_recorded_nothing_for_is_a_typed_outcome() {
    let capture = Capture::new();
    let traceparent = capture.begin();
    let case = CaseId::new(SuiteId::new("client-unit"), "never-arrived");
    let outcome = capture.finish(&traceparent, &case, false).unwrap();
    assert_eq!(
        outcome,
        TraceOutcome::NoSpans {
            trace_id: crate::report::TraceId::new(traceparent.trace_id())
        }
    );
}

#[test]
fn only_the_harness_traceparents_record_and_only_our_call_sites_are_enabled() {
    let capture = Capture::new();
    let subscriber = Registry::default().with(capture.layer());
    let mine = capture.begin();
    tracing::subscriber::with_default(subscriber, || {
        // No traceparent at all: a root span the sampler refuses.
        serve(&HeaderMap::new());
        assert!(!tracing::enabled!(target: "hyper::proto", tracing::Level::TRACE));
        serve(&headers_of(&mine.header()));
    });
    assert_eq!(capture.kept(), 2, "the harness's request alone: two spans");
    assert_eq!(
        capture.unregistered(),
        0,
        "no span of another trace recorded"
    );
}

#[test]
fn spans_of_traces_the_harness_did_not_begin_are_not_kept() {
    let capture = Capture::new();
    let subscriber = Registry::default().with(capture.layer());
    let stranger = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
    tracing::subscriber::with_default(subscriber, || serve(&headers_of(stranger)));
    assert_eq!(capture.kept(), 0);
}
