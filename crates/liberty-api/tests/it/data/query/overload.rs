//! `/data/query` when the database says no: a query over the scan limits,
//! a statement past its time limit, an exhausted pool, a burst of queries
//! larger than the query slots and writes beside saturated slots. Each is
//! a typed status (400, 504, 503 with `Retry-After`), never a 500 and
//! never an empty result.

use std::time::Duration;

use futures_util::future::join_all;
use http::StatusCode;
use liberty_core::{HttpLimits, Limits, ScanLimits};
use liberty_store::StoreOptions;
use liberty_testkit::TEST_LIMITS;
use serde_json::json;
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::super::lake::{
    ADMIN, HOST, exhaustible_pool, managed, query_slots, server, server_with, store_over,
};

pub(in crate::data) const DOCS: [&str; 3] = [
    r#"{"_id":"a","_type":"t"}"#,
    r#"{"_id":"b","_type":"t"}"#,
    r#"{"_id":"c","_type":"t"}"#,
];

const ALL: &str = "/v2025-02-19/data/query/d1?query=*";

/// A connection outside the server's pool that holds an `ACCESS
/// EXCLUSIVE` lock on the documents table until it is dropped: every
/// document read waits for it.
pub(in crate::data) async fn lock_documents(connect: &PgConnectOptions) -> sqlx::PgConnection {
    let mut admin = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::raw_sql("BEGIN; LOCK TABLE documents IN ACCESS EXCLUSIVE MODE")
        .execute(&mut admin)
        .await
        .unwrap();
    admin
}

#[sqlx::test]
async fn a_query_over_the_scan_limit_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let options = StoreOptions {
        scan: ScanLimits { max_rows: 1 },
        write: liberty_core::Limits::DEFAULT.write,
        ..StoreOptions::TEST
    };
    let store = store_over(pool.connect_lazy_with(connect), &options, &DOCS).await;
    let response = server(store)
        .await
        .request("GET", HOST, ALL, &[ADMIN])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let body = response.json();
    assert_eq!(body["error"]["type"], "validationError", "{body}");
    let description = body["error"]["description"].as_str().unwrap();
    assert!(description.contains("more than 1 rows"), "{description}");
}

/// SEC-1: the scan limit counts what a document holds once parsed, not
/// only its text: 10,000 zeros are 20 kB of text but 10,000 values.
#[sqlx::test]
async fn a_scan_counts_the_values_it_parses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let zeros = vec!["0"; 10_000].join(",");
    let doc = format!(r#"{{"_id":"z","_type":"t","n":[{zeros}]}}"#);
    let store = store_over(
        pool.connect_lazy_with(connect),
        &StoreOptions::TEST,
        &[&doc],
    )
    .await;
    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.scan = 100_000;
    let response = server_with(store, |state| state.query_limits(query_limits))
        .await
        .request("GET", HOST, ALL, &[ADMIN])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let body = response.json();
    assert_eq!(body["error"]["type"], "validationError", "{body}");
}

#[sqlx::test]
async fn a_statement_past_its_time_limit_is_504(pool: PgPoolOptions, connect: PgConnectOptions) {
    let options = StoreOptions {
        statement_timeout: Duration::from_millis(200),
        ..StoreOptions::TEST
    };
    let store = store_over(pool.connect_lazy_with(connect.clone()), &options, &DOCS).await;
    let server = server(store).await;
    let _lock = lock_documents(&connect).await;
    let response = server.request("GET", HOST, ALL, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::GATEWAY_TIMEOUT);
    let body = response.json();
    assert_eq!(body["statusCode"], 504, "{body}");
    assert_eq!(body["error"], "Gateway Timeout", "{body}");
}

#[sqlx::test]
async fn an_exhausted_pool_is_503_with_retry_after(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pool = exhaustible_pool(pool, &connect, 1);
    let store = store_over(pool.clone(), &StoreOptions::TEST, &DOCS).await;
    let server = server(store).await;
    let _held = pool.acquire().await.unwrap();
    let response = server.request("GET", HOST, ALL, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        response.headers.contains_key(http::header::RETRY_AFTER),
        "{:?}",
        response.headers
    );
    assert_eq!(
        response.json(),
        json!({"statusCode": 503, "error": "Service Unavailable", "message": "The server is busy, retry later"})
    );
}

/// A query compiles before it opens a snapshot, and one that reads no
/// documents opens none: with every document read blocked by a lock, `1`
/// still answers and a parse error is still the client's 400 (each only
/// checks that its dataset exists), and an unknown dataset is a 404 before
/// the query's own error.
#[sqlx::test]
async fn queries_that_read_nothing_open_no_snapshot(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store_over(
        pool.connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        &DOCS,
    )
    .await;
    let server = server(store).await;
    let _lock = lock_documents(&connect).await;
    let get = |path: &'static str| server.request("GET", HOST, path, &[ADMIN]);
    let constant = get("/v2025-02-19/data/query/d1?query=1").await;
    assert_eq!(constant.status, StatusCode::OK);
    assert_eq!(constant.json()["result"], 1);
    let broken = get("/v2025-02-19/data/query/d1?query=*%5B").await;
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    assert_eq!(broken.json()["error"]["type"], "queryParseError");
    let unknown = get("/v2025-02-19/data/query/nope?query=*%5B").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

/// More queries at once than the query slots, while the first ones wait on
/// a lock: the slots are the pool less its reserve
/// (`liberty_api::PoolPartition`), so every slot holder has a connection and
/// the rest wait for a slot, never for the pool. Each answers 200 once the
/// lock is released, or 504 at its deadline; none is a 503 or a 500.
#[sqlx::test]
async fn a_burst_larger_than_the_slots_waits_for_slots(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = pool
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(connect.clone());
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    // Dataset creation runs through the management pipeline.
    let server = server_with(store, managed).await;
    let lock = lock_documents(&connect).await;
    let release = async {
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        drop(lock);
    };
    let burst = join_all((0..16).map(|_| server.request("GET", HOST, ALL, &[ADMIN])));
    let ((), responses) = tokio::join!(release, burst);
    let statuses: Vec<StatusCode> = responses.iter().map(|r| r.status).collect();
    assert!(
        statuses
            .iter()
            .all(|s| matches!(*s, StatusCode::OK | StatusCode::GATEWAY_TIMEOUT)),
        "{statuses:?}"
    );
    assert!(statuses.contains(&StatusCode::OK), "{statuses:?}");
}

/// With every query slot taken by a query waiting on a lock, a write still
/// gets a connection from the pool's reserve at once (here dataset
/// creation; doc, listen and the control endpoints take theirs the same
/// way), instead of timing out behind the queries.
#[sqlx::test]
async fn a_write_gets_a_connection_while_the_slots_are_saturated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Five connections: two query slots, an export slot and a reserve of two.
    let pool = pool
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(connect.clone());
    assert_eq!(query_slots(5), 2);
    let store = store_over(pool, &StoreOptions::TEST, &DOCS).await;
    // Dataset creation runs through the management pipeline.
    let server = server_with(store, managed).await;
    let lock = lock_documents(&connect).await;
    let queries = join_all((0..4).map(|_| server.request("GET", HOST, ALL, &[ADMIN])));
    let write = async {
        // Long enough for the queries to take both slots and connections.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let created = server
            .send("PUT", HOST, "/v2025-02-19/datasets/d2", &[ADMIN], "")
            .await;
        // Only now may the queries go on: had the write waited for one of
        // their connections, it would have timed out (503).
        drop(lock);
        created
    };
    let (responses, created) = tokio::join!(queries, write);
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert!(
        responses.iter().all(|r| r.status == StatusCode::OK),
        "{:?}",
        responses.iter().map(|r| r.status).collect::<Vec<_>>()
    );
}

/// The size of the result a client leaves unread.
const RESULT: usize = 16 << 20;

/// SEC-1: a response the client does not read holds its result memory
/// after its query slot is free, so with one slot (a pool of 3) the next
/// query waits for its share instead of allocating past the bound, until
/// the stall rule (`response_write_stall`) drops the unread connection and
/// frees the memory. Shown by order, not by a short deadline: the next
/// query answers only once the unread response was cut off, which its
/// client sees when it finally reads (had the query not waited, the client
/// would read the whole response, its connection still served).
#[sqlx::test]
async fn an_unread_result_holds_its_memory_until_the_stall_rule_drops_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let text = "x".repeat(1 << 20);
    let doc = format!(r#"{{"_id":"big","_type":"t","text":"{text}"}}"#);
    let pool = pool.max_connections(3).connect_lazy_with(connect);
    assert_eq!(query_slots(3), 1);
    let store = store_over(pool, &StoreOptions::TEST, &[&doc]).await;
    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.output = 32 << 20;
    // The stall rule frees the memory well within the request timeout, so
    // the waiting query is answered, not timed out.
    let stall = TEST_LIMITS.request_timeout / 5;
    let server = server_with(store, |state| {
        state
            .limits(HttpLimits {
                response_write_stall: stall,
                ..TEST_LIMITS
            })
            .query_limits(query_limits)
    })
    .await;
    // 16 MiB of result, far more than the socket buffers take.
    let copies = vec!["*%5B_id%3D%3D%27big%27%5D%5B0%5D.text"; 16].join(",");
    let path = format!("/v1/data/query/d1?query=%5B{copies}%5D");
    let addr = server.base_url.trim_start_matches("http://");
    let mut reader = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    reader.write_all(request.as_bytes()).await.unwrap();
    let mut status = [0_u8; 12];
    reader.read_exact(&mut status).await.unwrap();
    assert_eq!(&status, b"HTTP/1.1 200");
    let small = "/v1/data/query/d1?query=1";
    let waited = server.request("GET", HOST, small, &[]).await;
    assert_eq!(waited.status, StatusCode::OK, "{:?}", waited.body);
    let read = tokio::time::timeout(TEST_LIMITS.request_timeout, read_until_cut(&mut reader))
        .await
        .expect("the unread response ends or is cut off");
    assert!(
        read < RESULT,
        "the unread response was sent whole ({read} bytes): the next query did not wait for its memory"
    );
}

/// Reads `stream` until the server closes it or `RESULT`-many bytes came
/// (a response sent whole on a connection kept alive); returns how many.
async fn read_until_cut(stream: &mut TcpStream) -> usize {
    let mut buffer = vec![0_u8; 64 << 10];
    let mut read = 0;
    while read < RESULT {
        match stream.read(&mut buffer).await {
            Ok(0) => break,
            Ok(bytes) => read += bytes,
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("reading the unread response: {error}"),
        }
    }
    read
}
