//! Admission gate refusals (`liberty.admission.refused`) and zero-change
//! response checks for 503/504 refusals.

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_api::telemetry::{AttributeValue, Telemetry};
use liberty_api::{AdmissionGates, GateKind};
use liberty_core::telemetry::{AttributeKey, Counter};
use liberty_core::{HttpLimits, Limits};
use liberty_store::{Store, StoreOptions};
use liberty_testkit::{
    CapturingRecorder, Instrument, TEST_LIMITS, TestServer, builder_with_store, spawn_server,
};
use serde_json::json;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{HOST, exhaustible_pool, store_over};

pub(super) const DOCS: [&str; 1] = [r#"{"_id":"a","_type":"t"}"#];
pub(super) const QUERY_D1: &str = "/v2025-02-19/data/query/d1?query=*";
const LISTEN_D1: &str = "/v1/data/listen/d1?query=*";

pub(super) async fn lock_documents(connect: &PgConnectOptions) -> sqlx::PgConnection {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE documents IN ACCESS EXCLUSIVE MODE")
        .execute(&mut conn)
        .await
        .unwrap();
    conn
}

pub(super) async fn start_recorded(
    store: Store,
    limits: &HttpLimits,
) -> (TestServer, Arc<CapturingRecorder>, AdmissionGates) {
    let recorder = Arc::new(CapturingRecorder::default());
    let telemetry = Telemetry::new(recorder.clone(), Limits::DEFAULT.telemetry);
    let state = builder_with_store(store)
        .limits(*limits)
        .telemetry(telemetry)
        .build()
        .unwrap();
    let gates = state.admission_gates();
    let server = spawn_server(state).await;
    (server, recorder, gates)
}

pub(super) use crate::data::lake::wait_for_in_use;

pub(super) fn refused_gates(recorder: &CapturingRecorder) -> Vec<&'static str> {
    recorder
        .of(Instrument::Counter(Counter::AdmissionRefused))
        .iter()
        .map(|rec| {
            assert_eq!(rec.value, 1.0);
            match rec.get(AttributeKey::LibertyGate) {
                Some(AttributeValue::Static(gate)) => gate,
                other => panic!("unexpected liberty.gate attribute: {other:?}"),
            }
        })
        .collect()
}

pub(super) async fn raw_get(base_url: &str, path: &str) -> StatusCode {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let addr = base_url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let head = std::str::from_utf8(&buf).unwrap();
    let code: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    StatusCode::from_u16(code).unwrap()
}

async fn assert_requests_refusal(pool: PgPoolOptions, connect: &PgConnectOptions) {
    let store = Store::from_pool(
        pool.max_connections(4).connect_lazy_with(connect.clone()),
        StoreOptions::TEST,
    )
    .unwrap();
    let limits = HttpLimits {
        max_concurrent_requests: 1,
        ..TEST_LIMITS
    };
    let (server, recorder, gates) = start_recorded(store, &limits).await;
    let lock = lock_documents(connect).await;
    let base = server.base_url.clone();
    let in_flight = tokio::spawn(async move { raw_get(&base, QUERY_D1).await });
    wait_for_in_use(&gates, GateKind::Requests, 1).await;
    let refused = server.get(HOST, QUERY_D1).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused_gates(&recorder), ["requests"]);
    drop(lock);
    assert_eq!(in_flight.await.unwrap(), StatusCode::OK);
    server.shutdown().await;
}

async fn assert_listeners_refusal(pool: PgPoolOptions, connect: &PgConnectOptions) {
    let store = Store::from_pool(
        pool.max_connections(4).connect_lazy_with(connect.clone()),
        StoreOptions::TEST,
    )
    .unwrap();
    let limits = HttpLimits {
        max_listeners: 1,
        ..TEST_LIMITS
    };
    let (server, recorder, gates) = start_recorded(store, &limits).await;
    let mut first = server.open_stream(HOST, LISTEN_D1, &[]).await;
    assert_eq!(first.status, StatusCode::OK);
    let _welcome = first.next_event(Duration::from_secs(5)).await.unwrap();
    wait_for_in_use(&gates, GateKind::Listeners, 1).await;
    let refused = server.get(HOST, LISTEN_D1).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused_gates(&recorder), ["listeners"]);
    drop(first);
    server.shutdown().await;
}

async fn assert_query_slot_refusal(pool: PgPoolOptions, connect: &PgConnectOptions) {
    let options = StoreOptions {
        statement_timeout: Duration::from_secs(5),
        idle_in_transaction_timeout: Duration::from_secs(10),
        ..StoreOptions::TEST
    };
    // 3 connections -> 1 query slot + 2 store reserve slots.
    let store = Store::from_pool(
        pool.max_connections(3).connect_lazy_with(connect.clone()),
        options,
    )
    .unwrap();
    let limits = HttpLimits {
        request_timeout: Duration::from_millis(1_500),
        ..TEST_LIMITS
    };
    let (server, recorder, gates) = start_recorded(store, &limits).await;
    let lock = lock_documents(connect).await;
    let base = server.base_url.clone();
    let first = tokio::spawn(async move { raw_get(&base, QUERY_D1).await });
    wait_for_in_use(&gates, GateKind::QuerySlot, 1).await;
    let refused = server.get(HOST, QUERY_D1).await;
    assert_eq!(refused.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(refused_gates(&recorder), ["query_slot"]);
    drop(lock);
    let first_status: StatusCode = first.await.unwrap();
    assert!(matches!(
        first_status,
        StatusCode::OK | StatusCode::GATEWAY_TIMEOUT
    ));
    server.shutdown().await;
}

async fn assert_db_pool_refusal(pool: PgPoolOptions, connect: &PgConnectOptions) {
    let raw_pool = exhaustible_pool(pool, connect, 1);
    let store = Store::from_pool(raw_pool.clone(), StoreOptions::TEST).unwrap();
    let (server, recorder, _gates) = start_recorded(store, &TEST_LIMITS).await;
    let held = raw_pool.acquire().await.unwrap();
    let refused = server.get(HOST, QUERY_D1).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused_gates(&recorder), ["db_pool"]);
    drop(held);
    server.shutdown().await;
}

/// Every OBS-4 admission gate records `Counter::AdmissionRefused` once per
/// refusal with its exact `liberty.gate` attribute: `requests`, `listeners`,
/// `query_slot` and `db_pool`.
#[sqlx::test]
async fn each_gate_counts_its_refusals(pool: PgPoolOptions, connect: PgConnectOptions) {
    let _seed = store_over(
        pool.clone().connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        &DOCS,
    )
    .await;
    assert_requests_refusal(pool.clone(), &connect).await;
    assert_listeners_refusal(pool.clone(), &connect).await;
    assert_query_slot_refusal(pool.clone(), &connect).await;
    assert_db_pool_refusal(pool, &connect).await;
}

/// Zero client-observable change: 503 and 504 refusal statuses, headers and
/// JSON bodies stay byte-identical when admission telemetry is enabled.
#[sqlx::test]
async fn refusal_bodies_unchanged(pool: PgPoolOptions, connect: PgConnectOptions) {
    let options = StoreOptions {
        statement_timeout: Duration::from_secs(5),
        idle_in_transaction_timeout: Duration::from_secs(10),
        ..StoreOptions::TEST
    };
    let store = store_over(
        pool.clone()
            .max_connections(3)
            .connect_lazy_with(connect.clone()),
        &options,
        &DOCS,
    )
    .await;
    let limits = HttpLimits {
        max_listeners: 1,
        request_timeout: Duration::from_millis(1_500),
        ..TEST_LIMITS
    };
    let (server, _recorder, gates) = start_recorded(store, &limits).await;

    let mut stream = server.open_stream(HOST, LISTEN_D1, &[]).await;
    assert_eq!(stream.status, StatusCode::OK);
    let _welcome = stream.next_event(Duration::from_secs(5)).await.unwrap();
    wait_for_in_use(&gates, GateKind::Listeners, 1).await;
    let listener_503 = server.get(HOST, LISTEN_D1).await;
    assert_eq!(listener_503.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(listener_503.headers["retry-after"], "1");
    assert_eq!(
        listener_503.json(),
        json!({
            "statusCode": 503,
            "error": "Service Unavailable",
            "message": "The server is busy, retry later"
        })
    );
    drop(stream);

    let lock = lock_documents(&connect).await;
    let base = server.base_url.clone();
    let first = tokio::spawn(async move { raw_get(&base, QUERY_D1).await });
    wait_for_in_use(&gates, GateKind::QuerySlot, 1).await;
    let slot_504 = server.get(HOST, QUERY_D1).await;
    assert_eq!(slot_504.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        slot_504.json(),
        json!({
            "statusCode": 504,
            "error": "Gateway Timeout",
            "message": "The request did not finish within 1500 ms"
        })
    );
    drop(lock);
    let first_status: StatusCode = first.await.unwrap();
    assert!(matches!(
        first_status,
        StatusCode::OK | StatusCode::GATEWAY_TIMEOUT
    ));
    server.shutdown().await;

    let raw_pool = exhaustible_pool(pool, &connect, 1);
    let small_store = Store::from_pool(raw_pool.clone(), StoreOptions::TEST).unwrap();
    let (small_server, _, _) = start_recorded(small_store, &TEST_LIMITS).await;
    let held = raw_pool.acquire().await.unwrap();
    let pool_503 = small_server.get(HOST, QUERY_D1).await;
    assert_eq!(pool_503.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(pool_503.headers["retry-after"], "1");
    assert_eq!(pool_503.body, listener_503.body);
    drop(held);
    small_server.shutdown().await;
}
