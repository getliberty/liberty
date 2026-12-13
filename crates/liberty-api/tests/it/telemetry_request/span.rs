//! The request span: its fields are attribute keys of the allowlist (an
//! exporting server sends them as span attributes), its request id follows
//! the 128-visible-ASCII rule, and it is at `info` only when traces are
//! exported, so the default filter creates none otherwise.

use std::sync::{Arc, Mutex};

use http::{HeaderMap, StatusCode};
use liberty_api::telemetry::{Propagation, Telemetry};
use liberty_core::telemetry::{AttributeKey, FieldSite};
use liberty_testkit::{offline_builder, spawn_server};
use tracing::span::{Attributes, Id};
use tracing::{Level, Subscriber};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, field::Visit};

/// A request span as created: its level and fields.
#[derive(Debug, Clone)]
struct Created {
    level: Level,
    fields: Vec<(String, String)>,
}

/// Captures every span named `request`.
#[derive(Debug, Clone, Default)]
struct Capture(Arc<Mutex<Vec<Created>>>);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Capture {
    fn on_new_span(&self, attributes: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
        if attributes.metadata().name() != "request" {
            return;
        }
        let mut fields = Fields(Vec::new());
        attributes.record(&mut fields);
        // Declared but not yet recorded fields (`http.route`) count too.
        for field in attributes.metadata().fields() {
            if !fields.0.iter().any(|(name, _)| name == field.name()) {
                fields.0.push((field.name().to_owned(), String::new()));
            }
        }
        let level = *attributes.metadata().level();
        self.0.lock().unwrap().push(Created {
            level,
            fields: fields.0,
        });
    }
}

struct Fields(Vec<(String, String)>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push((field.name().to_owned(), value.to_owned()));
    }
}

/// A propagation that continues nothing (a stand-in for the server's W3C
/// one: only the span level matters here).
#[derive(Debug)]
struct NoTrace;

impl Propagation for NoTrace {
    fn continue_trace(&self, _: &HeaderMap, _: &tracing::Span) {}

    fn inject(&self, _: &tracing::Span, _: &mut HeaderMap) {}
}

/// The request spans one `GET /health` with `headers` creates under a
/// subscriber at `filter`, with `telemetry`.
async fn request_spans(
    telemetry: Telemetry,
    filter: LevelFilter,
    headers: &[(&str, &str)],
) -> Vec<Created> {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone().with_filter(filter));
    let _guard = tracing::subscriber::set_default(subscriber);
    let server = spawn_server(offline_builder().telemetry(telemetry).build().unwrap()).await;
    let response = server.request("GET", "localhost", "/health", headers).await;
    assert_eq!(response.status, StatusCode::OK);
    server.shutdown().await;
    capture.0.lock().unwrap().clone()
}

#[tokio::test]
async fn request_span_fields_are_allowlisted_attribute_keys() {
    let traced = Telemetry::disabled().with_traces(Arc::new(NoTrace));
    let long_id = "a".repeat(300);
    let spans = request_spans(traced, LevelFilter::INFO, &[("x-request-id", &long_id)]).await;
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].level, Level::INFO);
    for (name, _) in &spans[0].fields {
        assert!(
            AttributeKey::allows_field(name, FieldSite::Span),
            "{name} is not allowlisted"
        );
    }
    let id = spans[0]
        .fields
        .iter()
        .find(|(name, _)| name == "liberty.request.id");
    assert_eq!(id.map(|(_, value)| value.as_str()), Some("[invalid]"));
}

#[tokio::test]
async fn untraced_requests_create_no_span_at_info() {
    let at_info = request_spans(Telemetry::disabled(), LevelFilter::INFO, &[]).await;
    assert!(at_info.is_empty(), "{at_info:?}");
    let at_debug = request_spans(Telemetry::disabled(), LevelFilter::DEBUG, &[]).await;
    assert_eq!(at_debug.len(), 1, "{at_debug:?}");
    assert_eq!(at_debug[0].level, Level::DEBUG);
}
