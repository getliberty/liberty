//! The replay's request really reaches the server's request span: the
//! `traceparent` header of `send.rs` and the harness server's propagation
//! (`harness/server.rs`) are wired, or a failing case would lose its trace.

use super::plan::{Plan, Request};
use super::replay;
use crate::report::{Outcome, TraceOutcome};
use crate::suites::client_unit::record::canned::Canned;
use crate::suites::client_unit::record::fixture::{Fixture, Target};
use crate::suites::client_unit::route::Kind;

fn failing_request() -> Request {
    let fixture = Fixture {
        id: "client-unit:a::b#0".parse().unwrap(),
        file: "a".into(),
        test: "b".into(),
        ordinal: 0,
        method: "GET".into(),
        target: Target::Global,
        path: "/v1/no-such-endpoint".into(),
        raw_query: None,
        query: Vec::new(),
        headers: Vec::new(),
        body: None,
        // The client was told 200; the server answers 404: the case fails.
        canned: Canned::Status {
            status: 200,
            body: crate::suites::client_unit::record::canned::CannedBody::Empty,
        },
    };
    Request {
        fixture,
        kind: Kind::Stateless,
        project: None,
        path_and_query: "/v1/no-such-endpoint".into(),
        headers: Vec::new(),
        body: None,
    }
}

#[test]
fn a_failing_replayed_request_carries_the_trace_its_traceparent_started() {
    let root = crate::workspace::root().unwrap();
    let plan = Plan {
        groups: vec![vec![failing_request()]],
        ..Plan::default()
    };
    let replayed = replay(&root, plan).unwrap();
    let result = &replayed.results[0];
    assert!(matches!(result.outcome, Outcome::Fail { .. }), "{result:?}");
    let Some(TraceOutcome::Captured(trace)) = &result.trace else {
        panic!(
            "a failed request that reached the server has a trace: {:?}",
            result.trace
        );
    };
    let spans = trace.otlp["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap();
    let parent = spans[0]["parentSpanId"].as_str().unwrap();
    // A root span has an empty parent: this one continues the harness's.
    assert_eq!(parent.len(), 16, "{spans:?}");
    assert_eq!(
        spans[0]["traceId"].as_str().unwrap(),
        trace.trace_id.to_string()
    );
}
