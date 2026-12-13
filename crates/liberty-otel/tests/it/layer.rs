//! The tuned layer exports Liberty's own spans with their fields only, and
//! the propagation parents a request span to the caller's.

use http::HeaderMap;
use liberty_api::telemetry::Propagation as _;
use liberty_otel::{W3cPropagation, span_layer};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

const CALLER_TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
const CALLER_SPAN: &str = "b7ad6b7169203331";

#[test]
fn only_our_spans_export_with_their_fields_and_the_callers_parent() {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = Registry::default().with(span_layer(&provider, "test"));
    let mut headers = HeaderMap::new();
    headers.insert(
        "traceparent",
        format!("00-{CALLER_TRACE}-{CALLER_SPAN}-01")
            .parse()
            .unwrap(),
    );
    tracing::subscriber::with_default(subscriber, || {
        let ours = tracing::info_span!(target: "liberty_api::request", "request", answer = 42_i64);
        W3cPropagation::default().continue_trace(&headers, &ours);
        drop(ours.entered());
        drop(tracing::info_span!(target: "hyper::proto", "theirs").entered());
    });
    let spans = exporter.get_finished_spans().unwrap();
    assert_eq!(spans.len(), 1, "{spans:?}");
    let span = &spans[0];
    assert_eq!(span.span_context.trace_id().to_string(), CALLER_TRACE);
    assert_eq!(span.parent_span_id.to_string(), CALLER_SPAN);
    let keys: Vec<&str> = span.attributes.iter().map(|kv| kv.key.as_str()).collect();
    assert_eq!(keys, ["answer"], "no location, thread or target attributes");
}
