//! Each attempt records its duration with a closed result and failure
//! class, and a delivered message its lag from the commit: no hook,
//! message, URL or dataset is recorded.

use std::sync::Arc;

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{CapturingRecorder, Instrument};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::*;
use super::receiver::{Receiver, Reply};

#[sqlx::test(migrations = false)]
async fn attempts_record_result_and_class_and_deliveries_their_lag(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(vec![Reply::status(StatusCode::INTERNAL_SERVER_ERROR)]).await;
    lake.hook(json!({"url": receiver.url("/in")})).await;
    lake.commit("t1", create("a", "post", "Hello")).await;
    let recorder = Arc::new(CapturingRecorder::default());
    let mut node = lake.workers_recording(Some(WorkerMetrics::new(recorder.clone())));
    node.until(|| receiver.received().len() == 2).await;

    let attempts = recorder.of(Instrument::Histogram(Histogram::WebhookAttemptDuration));
    let seen: Vec<_> = attempts
        .iter()
        .map(|attempt| {
            assert!(attempt.value >= 0.0);
            let keys: Vec<_> = attempt.attributes.iter().map(|a| a.key).collect();
            assert!(
                keys.iter().all(|key| matches!(
                    key,
                    AttributeKey::LibertyWebhookResult | AttributeKey::ErrorType
                )),
                "{keys:?}"
            );
            (
                attempt.get(AttributeKey::LibertyWebhookResult),
                attempt.get(AttributeKey::ErrorType),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (
                Some(AttributeValue::Static("retry")),
                Some(AttributeValue::Static("http"))
            ),
            (Some(AttributeValue::Static("delivered")), None),
        ]
    );
    let lags = recorder.of(Instrument::Histogram(Histogram::WebhookDeliveryLag));
    assert_eq!(lags.len(), 1, "{lags:?}");
    assert_eq!(lags[0].attributes, []);
    assert!((0.0..60.0).contains(&lags[0].value), "{}", lags[0].value);
}
