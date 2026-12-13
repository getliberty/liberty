//! `http.server.request.body.size` and `http.server.response.body.size`:
//! recorded with the duration's attributes when the size is known (a
//! request's `Content-Length`, a buffered response), never guessed.

use liberty_api::telemetry::AttributeValue;
use liberty_core::Limits;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{Instrument, offline_builder, spawn_server};

use super::recorded::capturing;

#[tokio::test]
async fn body_sizes_are_recorded_when_known() {
    let (telemetry, recorder) = capturing(Limits::DEFAULT.telemetry);
    let server = spawn_server(offline_builder().telemetry(telemetry).build().unwrap()).await;
    let health = server.get("localhost", "/health").await;
    let posted = server
        .send("POST", "localhost", "/health", &[], "abcde")
        .await;
    server.shutdown().await;

    let requests = recorder.of(Instrument::Histogram(Histogram::HttpServerRequestBodySize));
    // The GET sent no body and no Content-Length: only the POST records.
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!((requests[0].value - 5.0).abs() < f64::EPSILON);
    assert_eq!(
        requests[0].get(AttributeKey::HttpRequestMethod),
        Some(AttributeValue::Static("POST"))
    );
    assert_eq!(
        requests[0].get(AttributeKey::HttpResponseStatusCode),
        Some(AttributeValue::Integer(i64::from(posted.status.as_u16())))
    );

    let responses = recorder.of(Instrument::Histogram(Histogram::HttpServerResponseBodySize));
    let health_size = responses
        .iter()
        .find(|r| r.get(AttributeKey::HttpRequestMethod) == Some(AttributeValue::Static("GET")))
        .unwrap_or_else(|| panic!("{responses:?}"));
    #[expect(clippy::cast_precision_loss, reason = "a short test body")]
    let expected = health.body.len() as f64;
    assert!((health_size.value - expected).abs() < f64::EPSILON);
    assert_eq!(
        health_size.get(AttributeKey::HttpRoute),
        Some(AttributeValue::Static("/health"))
    );
}
