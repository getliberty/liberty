//! The exported request span follows the HTTP server conventions (name
//! `{method} {http.route}`, kind server, `url.path` the route template, no
//! `url.query`), continues the caller's trace, and a `traceparent` changes
//! no response header.

use http::HeaderMap;
use liberty_core::Limits;
use opentelemetry_proto::tonic::trace::v1::span::SpanKind;
use opentelemetry_proto::tonic::trace::v1::{Span, status::StatusCode as SpanStatus};

use super::receiver::{Collector, DecodedExports as _, http_status, keys, string};
use super::traces::{CALLER_SPAN, CALLER_TRACE, hex};
use super::{export, observe};

/// A query whose text must reach no span.
const QUERY: &str = "/v2025-02-19/data/query/production?query=*[secret==%22canary%22]";
const QUERY_ROUTE: &str = "/{version}/data/query/{dataset}";

/// The server spans of `GET`s of each path with its headers on a project
/// host, exported with every root span sampled and a caller's sampled flag
/// honoured, and each response's headers.
async fn exported(paths: &[(&str, &[(&str, &str)])]) -> (Vec<Span>, Vec<HeaderMap>) {
    let collector = Collector::answering();
    let url = collector.url();
    let export = export(&[
        "--otlp-endpoint",
        &url,
        "--traces-sampler",
        "always_on",
        "--traces-remote-sampled",
        "honoured",
    ]);
    let (observed, guard) = observe(&export, Limits::DEFAULT.telemetry, "info").await;
    let mut headers = Vec::new();
    for (path, sent) in paths {
        let response = observed
            .server
            .request("GET", "p1.localhost", path, sent)
            .await;
        headers.push(response.headers);
    }
    observed.server.shutdown().await;
    drop(guard);
    assert!(observed.pipeline.shutdown().await.is_clean());
    let spans = collector
        .spans()
        .into_iter()
        .filter(|span| span.kind == SpanKind::Server as i32)
        .collect();
    (spans, headers)
}

#[tokio::test]
async fn server_span_follows_http_semconv() {
    let (spans, _) = exported(&[(QUERY, &[])]).await;
    assert_eq!(spans.len(), 1, "{spans:?}");
    let span = &spans[0];
    assert_eq!(span.name, format!("GET {QUERY_ROUTE}"));
    let attributes = &span.attributes;
    assert_eq!(string(attributes, "url.path"), Some(QUERY_ROUTE));
    assert_eq!(string(attributes, "http.route"), Some(QUERY_ROUTE));
    assert_eq!(string(attributes, "http.request.method"), Some("GET"));
    assert_eq!(string(attributes, "url.scheme"), Some("http"));
    let status = http_status(span);
    // The offline store fails the query: a server error marks the span.
    assert!(status >= 500, "{status}");
    let span_status = span.status.as_ref().map(|status| status.code);
    assert_eq!(span_status, Some(SpanStatus::Error as i32), "{span:?}");
    for key in keys(attributes) {
        assert!(
            key.parse::<liberty_core::telemetry::AttributeKey>().is_ok(),
            "{key}"
        );
    }
    assert!(!format!("{span:?}").contains("canary"), "{span:?}");
}

#[tokio::test]
async fn traceparent_joins_the_callers_trace() {
    let traceparent = format!("00-{CALLER_TRACE}-{CALLER_SPAN}-01");
    let (spans, _) = exported(&[(QUERY, &[("traceparent", traceparent.as_str())])]).await;
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(hex(&spans[0].trace_id), CALLER_TRACE);
    assert_eq!(hex(&spans[0].parent_span_id), CALLER_SPAN);
}

#[tokio::test]
async fn trace_headers_change_no_response_header() {
    let traceparent = format!("00-{CALLER_TRACE}-{CALLER_SPAN}-01");
    let id = ("x-request-id", "4bf92f35-77b3-4da6");
    let with = [
        id,
        ("traceparent", traceparent.as_str()),
        ("tracestate", "vendor=opaque"),
    ];
    let (spans, mut headers) = exported(&[(QUERY, &[id]), (QUERY, &with)]).await;
    assert_eq!(spans.len(), 2, "{spans:?}");
    for response in &mut headers {
        // The only header that may differ: the clock.
        response.remove(http::header::DATE);
    }
    assert_eq!(headers[0], headers[1]);
    assert!(!headers[1].contains_key("traceparent"));
    assert!(!headers[1].contains_key("tracestate"));
}
