//! Leading repeated slash normalization (`//...` -> `/`) before Axum route matching.

use std::sync::{Arc, Mutex};

use http::StatusCode;
use liberty_api::telemetry::Telemetry;
use liberty_testkit::{offline_builder, offline_state, spawn_server};
use serde_json::json;
use tracing::Subscriber;
use tracing::span::{Attributes, Id, Record};
use tracing_subscriber::Layer;
use tracing_subscriber::field::Visit;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;

const HOST: &str = "e2eproj1.localhost";

#[derive(Clone, Default)]
struct RouteCapture(Arc<Mutex<Vec<String>>>);

impl RouteCapture {
    fn capture(&self, mut visitor: RouteVisitor) {
        if let Some(route) = visitor.0.take() {
            self.0.lock().unwrap().push(route);
        }
    }
}

/// The route is captured whether the span is created with it or records
/// it later.
impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RouteCapture {
    fn on_new_span(&self, attributes: &Attributes<'_>, _id: &Id, _ctx: Context<'_, S>) {
        let mut visitor = RouteVisitor(None);
        attributes.record(&mut visitor);
        self.capture(visitor);
    }

    fn on_record(&self, _id: &Id, values: &Record<'_>, _ctx: Context<'_, S>) {
        let mut visitor = RouteVisitor(None);
        values.record(&mut visitor);
        self.capture(visitor);
    }
}

struct RouteVisitor(Option<String>);

impl Visit for RouteVisitor {
    fn record_debug(&mut self, _field: &tracing::field::Field, _value: &dyn std::fmt::Debug) {}

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "http.route" {
            self.0 = Some(value.to_owned());
        }
    }
}

#[tokio::test]
async fn leading_slash_normalization_routes_export_and_mutate_but_keeps_internal_double_slashes() {
    let server = spawn_server(offline_state()).await;

    let health = server.get(HOST, "//health").await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.json(), json!({"status": "ok"}));

    // Leading `//` routes to `/data/export/{dataset}` with raw query preserved
    // (unknown query param reaches ExportParams::parse -> 400, not 501).
    let export_bad_param = server
        .get(HOST, "//v2024-01-29/data/export/e2e?unknownParam=1")
        .await;
    assert_eq!(export_bad_param.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        export_bad_param.json()["error"]["type"],
        json!("httpUnknownQueryStringParameters")
    );

    // Leading `//` routes to `POST /data/mutate/{dataset}` (missing auth -> 401, not 501).
    let mutate_unauth = server
        .send(
            "POST",
            HOST,
            "//v2024-01-29/data/mutate/e2e",
            &[("content-type", "application/json")],
            r#"{"mutations":[]}"#,
        )
        .await;
    assert_eq!(mutate_unauth.status, StatusCode::UNAUTHORIZED);

    // Internal `//` is NEVER collapsed, even when a leading `//` is collapsed.
    let internal = server.get(HOST, "/v2024-01-29/data//export/e2e").await;
    assert_eq!(internal.status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        internal.json()["message"],
        json!("GET /v2024-01-29/data//export/e2e is not implemented")
    );

    let both = server.get(HOST, "//v2024-01-29/data//export/e2e").await;
    assert_eq!(both.status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        both.json()["message"],
        json!("GET /v2024-01-29/data//export/e2e is not implemented")
    );
}

#[tokio::test]
async fn leading_slash_normalized_request_records_matched_http_route() {
    let capture = RouteCapture::default();
    let subscriber =
        tracing_subscriber::registry().with(capture.clone().with_filter(LevelFilter::DEBUG));
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = spawn_server(
        offline_builder()
            .telemetry(Telemetry::disabled())
            .build()
            .unwrap(),
    )
    .await;

    let response = server
        .get(HOST, "//v2024-01-29/data/export/e2e?unknownParam=1")
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    server.shutdown().await;

    let routes = capture.0.lock().unwrap().clone();
    assert_eq!(routes, vec!["/{version}/data/export/{dataset}"]);
}
