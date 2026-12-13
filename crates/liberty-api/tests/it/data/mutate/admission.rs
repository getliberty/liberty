//! The commit limits and what a commit holds while it runs (review S3):
//! commits blocked on a row lock hold write connections only, so reads
//! still answer, and a commit past the node's limit is shed at once. What
//! is decided before the body is read (review A10): an anonymous caller,
//! and a permit that a client abandoning its body gives back.

use std::time::Duration;

use futures_util::future::join_all;
use http::StatusCode;
use liberty_core::WriteLimits;
use liberty_store::StoreOptions;
use liberty_testkit::TestServer;
use serde_json::json;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::data::lake::{ADMIN, HOST, server, store_over};

/// Two commit connections, and a lock wait longer than the test.
const OPTIONS: StoreOptions = StoreOptions {
    write: WriteLimits {
        commit_connections: 2,
        commit_lock_timeout: Duration::from_secs(20),
        ..WriteLimits::DEFAULT
    },
    ..StoreOptions::TEST
};

/// One commit connection, so one commit permit on the node.
const ONE_PERMIT: StoreOptions = StoreOptions {
    write: WriteLimits {
        commit_connections: 1,
        ..WriteLimits::DEFAULT
    },
    ..StoreOptions::TEST
};

/// A mutate whose head promises a body far longer than the `{` it sends,
/// on a raw connection left open.
async fn unfinished_mutate(server: &TestServer, auth: Option<(&str, &str)>) -> TcpStream {
    let addr = server.base_url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let auth = auth.map_or(String::new(), |(name, value)| {
        format!("{name}: {value}\r\n")
    });
    let head = format!(
        "POST /v2025-02-19/data/mutate/d1 HTTP/1.1\r\nhost: {HOST}\r\n{auth}\
         content-type: application/json\r\ncontent-length: 1000000\r\n\r\n{{"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
}

/// The status line of the response on `stream`, within five seconds.
async fn status_line(stream: &mut TcpStream) -> String {
    let mut buffer = [0_u8; 64];
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer)).await;
    let read = read.expect("an answer before the body ends").unwrap();
    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
    text.lines()
        .next()
        .unwrap_or_else(|| panic!("no status line: {text:?}"))
        .to_owned()
}

#[sqlx::test]
async fn an_anonymous_mutate_is_401_before_its_body_is_read(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store_over(pool.connect_lazy_with(connect.clone()), &ONE_PERMIT, &[]).await;
    let server = server(store).await;
    let mut stream = unfinished_mutate(&server, None).await;
    assert_eq!(status_line(&mut stream).await, "HTTP/1.1 401 Unauthorized");
}

#[sqlx::test]
async fn a_client_that_abandons_its_body_gives_its_permit_back(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [r#"{"_id":"a","_type":"t"}"#];
    let store = store_over(pool.connect_lazy_with(connect.clone()), &ONE_PERMIT, &docs).await;
    let server = server(store).await;
    let stream = unfinished_mutate(&server, Some(ADMIN)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        patch(&server, "t1").await,
        StatusCode::TOO_MANY_REQUESTS,
        "the unfinished request holds the node's one permit"
    );
    drop(stream);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match patch(&server, "t2").await {
            StatusCode::OK => break,
            status => assert!(
                tokio::time::Instant::now() < deadline,
                "the permit never came back: {status}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn patch(server: &TestServer, txn: &str) -> StatusCode {
    let body = json!({"mutations": [{"patch": {"id": "a", "set": {"n": txn}}}],
                      "transactionId": txn});
    let path = "/v2025-02-19/data/mutate/d1";
    let response = server
        .send("POST", HOST, path, &[ADMIN], &body.to_string())
        .await;
    response.status
}

/// Holds a row lock on document `a` until the connection is dropped.
async fn lock_a(connect: &PgConnectOptions) -> sqlx::PgConnection {
    let mut admin = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::raw_sql("BEGIN; SELECT 1 FROM documents WHERE id = 'a' FOR UPDATE")
        .execute(&mut admin)
        .await
        .unwrap();
    admin
}

#[sqlx::test]
async fn commits_waiting_on_a_lock_leave_reads_answering_and_shed_the_next(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [r#"{"_id":"a","_type":"t"}"#, r#"{"_id":"b","_type":"t"}"#];
    let read_pool = pool.max_connections(4).connect_lazy_with(connect.clone());
    let server = server(store_over(read_pool, &OPTIONS, &docs).await).await;
    let lock = lock_a(&connect).await;
    let commits = join_all(["t1", "t2"].map(|txn| patch(&server, txn)));
    let probe = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let read = server.request("GET", HOST, "/v2025-02-19/data/doc/d1/b", &[ADMIN]);
        let read = tokio::time::timeout(Duration::from_secs(3), read).await;
        let shed = patch(&server, "t3").await;
        drop(lock);
        (read.map(|response| response.status), shed)
    };
    let (committed, (read, shed)) = tokio::join!(commits, probe);
    assert_eq!(
        read.ok(),
        Some(StatusCode::OK),
        "a read answers while commits wait"
    );
    assert_eq!(shed, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(committed, [StatusCode::OK, StatusCode::OK]);
}
