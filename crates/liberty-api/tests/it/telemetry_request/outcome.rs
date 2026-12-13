//! The outcome of each refusal, on the tenant counter and the HTTP
//! histogram.

use std::time::Duration;

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_store::StoreOptions;
use liberty_testkit::Instrument;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::recorded::{QUERY_D1, QUERY_ROUTE, recorded_server, tenant_requests};
use crate::data::lake::{HOST, exhaustible_pool, issue, store_over};

/// The outcome of each refused query, on both the tenant counter and the
/// HTTP histogram (`error.type` on server errors only).
#[sqlx::test]
async fn outcomes_cover_401_403_404_503_504(pool: PgPoolOptions, connect: PgConnectOptions) {
    let options = StoreOptions {
        statement_timeout: Duration::from_millis(200),
        ..StoreOptions::TEST
    };
    let pool = exhaustible_pool(pool, &connect, 2);
    let store = store_over(pool.clone(), &options, &[r#"{"_id":"a","_type":"t"}"#]).await;
    let viewer = format!("Bearer {}", issue(&store, "p1", "viewer").await);
    let (server, recorder) = recorded_server(store).await;

    let unknown = ("authorization", "Bearer not-a-token");
    let status = server
        .request("GET", HOST, QUERY_D1, &[unknown])
        .await
        .status;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mutation = r#"{"mutations":[{"create":{"_id":"b","_type":"t"}}]}"#;
    let mutate = "/v2025-02-19/data/mutate/d1";
    let as_viewer = [("authorization", viewer.as_str())];
    let status = server
        .send("POST", HOST, mutate, &as_viewer, mutation)
        .await
        .status;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let missing = "/v2025-02-19/data/query/missing?query=*";
    assert_eq!(
        server.get(HOST, missing).await.status,
        StatusCode::NOT_FOUND
    );
    {
        // Every document read waits for this lock, past the statement
        // timeout.
        let mut lock = sqlx::PgConnection::connect_with(&connect).await.unwrap();
        sqlx::raw_sql("BEGIN; LOCK TABLE documents IN ACCESS EXCLUSIVE MODE")
            .execute(&mut lock)
            .await
            .unwrap();
        let status = server.get(HOST, QUERY_D1).await.status;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    }
    {
        let _held = [pool.acquire().await.unwrap(), pool.acquire().await.unwrap()];
        let status = server.get(HOST, QUERY_D1).await.status;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    server.shutdown().await;

    let outcomes: Vec<_> = tenant_requests(&recorder)
        .iter()
        .map(|recording| recording.get(AttributeKey::LibertyOutcome))
        .collect();
    let expected = [
        "unauthorized",
        "forbidden",
        "not_found",
        "timeout",
        "overloaded",
    ];
    assert_eq!(
        outcomes,
        expected.map(|outcome| Some(AttributeValue::Static(outcome)))
    );
    let errors: Vec<_> = recorder
        .of(Instrument::Histogram(Histogram::HttpServerRequestDuration))
        .iter()
        .map(|recording| {
            (
                recording.get(AttributeKey::HttpRoute),
                recording.get(AttributeKey::ErrorType),
            )
        })
        .collect();
    let query = Some(AttributeValue::Static(QUERY_ROUTE));
    let mutate_route = Some(AttributeValue::Static("/{version}/data/mutate/{dataset}"));
    assert_eq!(
        errors,
        [
            (query, None),
            (mutate_route, None),
            (query, None),
            (query, Some(AttributeValue::Static("timeout"))),
            (query, Some(AttributeValue::Static("overloaded"))),
        ]
    );
}
