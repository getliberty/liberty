//! A commit records `liberty.commit.duration` by its closed result.

use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{CapturingRecorder, Instrument};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST};
use crate::telemetry_query::capture::observed_server;

const MUTATE: &str = "/v2025-02-19/data/mutate/d1";

fn commit_results(recorder: &CapturingRecorder) -> Vec<AttributeValue> {
    recorder
        .of(Instrument::Histogram(Histogram::CommitDuration))
        .iter()
        .map(|commit| {
            assert_eq!(commit.attributes.len(), 1, "{commit:?}");
            assert!(commit.value >= 0.0 && commit.value < 10.0, "{commit:?}");
            commit.get(AttributeKey::LibertyCommitResult).unwrap()
        })
        .collect()
}

#[sqlx::test]
async fn commits_record_their_duration_by_result(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _store, recorder) = observed_server(pool, &connect, &[]).await;
    let create = r#"{"mutations":[{"create":{"_id":"a","_type":"post"}}],"transactionId":"t1"}"#;
    let headers = [ADMIN, ("content-type", "application/json")];
    assert_eq!(
        server
            .send("POST", HOST, MUTATE, &headers, create)
            .await
            .status,
        200
    );
    // The same transaction id again; then a create of an existing id.
    assert_eq!(
        server
            .send("POST", HOST, MUTATE, &headers, create)
            .await
            .status,
        409
    );
    let again = r#"{"mutations":[{"create":{"_id":"a","_type":"post"}}]}"#;
    assert_eq!(
        server
            .send("POST", HOST, MUTATE, &headers, again)
            .await
            .status,
        409
    );
    server.shutdown().await;

    assert_eq!(
        commit_results(&recorder),
        ["committed", "exists", "rejected"].map(AttributeValue::Static)
    );
}
