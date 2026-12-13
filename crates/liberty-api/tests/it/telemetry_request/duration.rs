//! `http.server.request.duration`: method, route template, status.

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::Limits;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{Instrument, offline_builder, spawn_server};

use super::recorded::{capturing, tenant_requests};

#[tokio::test]
async fn request_duration_names_method_route_and_status() {
    let (telemetry, recorder) = capturing(Limits::DEFAULT.telemetry);
    let server = spawn_server(offline_builder().telemetry(telemetry).build().unwrap()).await;
    assert_eq!(
        server.get("localhost", "/health").await.status,
        StatusCode::OK
    );
    let unrouted = server.get("localhost", "/no/such/route").await;
    server.shutdown().await;

    let durations = recorder.of(Instrument::Histogram(Histogram::HttpServerRequestDuration));
    assert_eq!(durations.len(), 2, "{durations:?}");
    let health = &durations[0];
    assert_eq!(
        health.get(AttributeKey::HttpRequestMethod),
        Some(AttributeValue::Static("GET"))
    );
    assert_eq!(
        health.get(AttributeKey::HttpRoute),
        Some(AttributeValue::Static("/health"))
    );
    assert_eq!(
        health.get(AttributeKey::HttpResponseStatusCode),
        Some(AttributeValue::Integer(200))
    );
    assert_eq!(health.get(AttributeKey::ErrorType), None);
    assert!(health.value >= 0.0 && health.value < 10.0, "{health:?}");
    // An unrouted request records no route: never its raw path.
    assert_eq!(durations[1].get(AttributeKey::HttpRoute), None);
    assert_eq!(
        durations[1].get(AttributeKey::HttpResponseStatusCode),
        Some(AttributeValue::Integer(i64::from(unrouted.status.as_u16())))
    );
    // Neither names a project: no tenant instrument is recorded.
    assert_eq!(tenant_requests(&recorder), []);
}
