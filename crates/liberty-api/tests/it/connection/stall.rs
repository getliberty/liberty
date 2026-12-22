//! Clients that stop taking a response, or take it a byte now and then,
//! lose their connection (`response_write_stall`, `min_response_rate`;
//! security audit 2026-12-03, SEC-2, review R5 rounds 2 and 3, N1 and N3).
//! A client above the rate gets its whole response, and a listener that
//! reads its heartbeats stays open. The rate alone: `rate.rs`; retiring a
//! connection: `retire.rs`.

use std::time::Duration;

use http::StatusCode;
use std::num::NonZeroU64;

use axum::body::Bytes;
use h2::client::SendRequest;
use liberty_core::{HttpLimits, MinDataRate, MinResponseRate};
use liberty_testkit::{TEST_LIMITS, TestServer};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::data::lake::{HOST, server_with, store};

/// The stall limit under test (longer than the test heartbeat,
/// `TEST_LIMITS`).
const STALL: Duration = Duration::from_millis(600);

/// The rate under test.
pub(super) const RATE: MinDataRate = MinDataRate {
    bytes_per_second: NonZeroU64::new(256 << 10).unwrap(),
    grace: Duration::from_millis(500),
};

/// The large string's length.
pub(super) const BIG: usize = 1 << 20;

/// Copies of the large string in a response too large for the socket
/// buffers of both ends.
pub(super) const MANY: usize = 16;

/// How long a test waits for the server to drop a connection.
pub(super) const WAIT: Duration = Duration::from_secs(10);

fn limits() -> HttpLimits {
    HttpLimits {
        response_write_stall: STALL,
        min_response_rate: MinResponseRate::Enforced(RATE),
        ..TEST_LIMITS
    }
}

/// A server whose dataset holds one document with a [`BIG`] string.
async fn big_server(pool: PgPoolOptions, connect: PgConnectOptions) -> TestServer {
    text_server(pool, connect, BIG, &limits()).await
}

/// A server with `limits` whose dataset holds one document with a string
/// of `len` bytes.
pub(super) async fn text_server(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    len: usize,
    limits: &HttpLimits,
) -> TestServer {
    let doc = format!(
        r#"{{"_id":"big","_type":"t","text":"{}"}}"#,
        "x".repeat(len)
    );
    server_with(store(pool, &connect, &[&doc]).await, |state| {
        state.limits(*limits)
    })
    .await
}

/// An HTTP/2 connection to `server` whose streams start with a window of
/// `window` bytes, and the task driving it.
pub(crate) async fn http2(
    server: &TestServer,
    window: u32,
) -> (SendRequest<Bytes>, JoinHandle<Result<(), h2::Error>>) {
    let addr = server.base_url.trim_start_matches("http://");
    let (client, connection) = h2::client::Builder::new()
        .initial_window_size(window)
        .handshake::<_, Bytes>(TcpStream::connect(addr).await.unwrap())
        .await
        .unwrap();
    (client, tokio::spawn(connection))
}

/// A GET request for `path` on the test host.
pub(crate) fn get(path: &str) -> http::Request<()> {
    http::Request::get(format!("http://{HOST}{path}"))
        .body(())
        .unwrap()
}

/// A query path whose response holds `copies` of the string.
pub(super) fn big_path(copies: usize) -> String {
    let text = r#"*[_id=="big"][0].text"#;
    let query = format!("[{}]", vec![text; copies].join(","))
        .replace('"', "%22")
        .replace('[', "%5B")
        .replace(']', "%5D")
        .replace('=', "%3D");
    format!("/v1/data/query/d1?query={query}")
}

/// An HTTP/1 GET of `path` on a socket with a small receive buffer, read
/// up to the end of the status line.
pub(super) async fn get_http1(server: &TestServer, path: &str) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let addr = server
        .base_url
        .trim_start_matches("http://")
        .parse()
        .unwrap();
    let mut stream = socket.connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut byte = [0_u8; 1];
        let read = tokio::time::timeout(WAIT, stream.read(&mut byte)).await;
        assert_eq!(read.expect("a status line").unwrap(), 1, "closed early");
        line.push(byte[0]);
    }
    assert!(line.starts_with(b"HTTP/1.1 200"), "{line:?}");
    stream
}

/// Reads from `stream` until the server closes it: what arrived.
pub(super) async fn read_rest(stream: &mut TcpStream) -> usize {
    let mut received = Vec::new();
    let read = tokio::time::timeout(WAIT, stream.read_to_end(&mut received))
        .await
        .expect("the server closes the connection");
    if let Err(error) = read {
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset, "{error}");
    }
    received.len()
}

#[sqlx::test]
async fn an_http1_client_that_stops_reading_is_dropped(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = big_server(pool, connect).await;
    let mut stream = get_http1(&server, &big_path(MANY)).await;
    // Read nothing more for well past the limit, then take what was sent.
    tokio::time::sleep(STALL * 4).await;
    let received = read_rest(&mut stream).await;
    assert!(
        received < BIG * MANY,
        "the whole response arrived: {received}"
    );
}

#[sqlx::test]
async fn an_http1_client_reading_a_byte_now_and_then_is_dropped(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = big_server(pool, connect).await;
    let mut stream = get_http1(&server, &big_path(MANY)).await;
    // A byte per 0.8 x the limit, for several times the limit.
    let until = Instant::now() + STALL * 5;
    while Instant::now() < until {
        tokio::time::sleep(STALL * 4 / 5).await;
        let mut byte = [0_u8; 1];
        let read = stream.read(&mut byte).await;
        if read.as_ref().is_ok_and(|read| *read == 0) || read.is_err() {
            break;
        }
    }
    // Then read fast: a connection the server kept would now deliver the
    // whole response.
    let received = read_rest(&mut stream).await;
    assert!(
        received < BIG * MANY,
        "the whole response arrived: {received}"
    );
}

#[sqlx::test]
async fn an_http2_client_opening_its_window_a_byte_at_a_time_is_dropped(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = big_server(pool, connect).await;
    let (mut client, driver) = http2(&server, 1).await;
    let (response, _) = client.send_request(get(&big_path(MANY)), true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let started = Instant::now();
    let mut received = 0;
    // One byte of window per 0.4 × the limit, and a /health request now
    // and then, so the connection is never idle.
    while let Some(Ok(data)) = body.data().await {
        received += data.len();
        assert!(
            started.elapsed() < WAIT,
            "still open, {received} bytes read"
        );
        tokio::time::sleep(STALL * 2 / 5).await;
        body.flow_control().release_capacity(data.len()).unwrap();
        if received % 4 == 0 && client.send_request(get("/health"), true).is_err() {
            break;
        }
    }
    assert!(received < BIG * MANY, "{received}");
    tokio::time::timeout(WAIT, driver)
        .await
        .expect("the server drops the connection")
        .unwrap()
        .unwrap_or_else(|error| assert!(error.is_io() || error.is_go_away(), "{error}"));
}

#[sqlx::test]
async fn a_slow_client_above_the_rate_gets_the_whole_response(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = big_server(pool, connect).await;
    let copies = 4;
    let mut stream = get_http1(&server, &big_path(copies)).await;
    // 64 KiB every 50 ms: about 1.25 MiB/s, five times the rate. The pause
    // is per 64 KiB, not per read: on Linux a read returns no more than the
    // small receive buffer holds, which was a client below the rate.
    let mut received = 0;
    let mut unpaced = 0;
    let mut chunk = vec![0_u8; 64 << 10];
    loop {
        let read = tokio::time::timeout(WAIT, stream.read(&mut chunk))
            .await
            .expect("data keeps coming")
            .unwrap();
        if read == 0 {
            break;
        }
        received += read;
        unpaced += read;
        if unpaced >= chunk.len() {
            unpaced -= chunk.len();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    assert!(received > BIG * copies, "cut off after {received} bytes");
}

#[sqlx::test]
async fn a_listener_that_reads_its_heartbeats_stays_open(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server_with(store(pool, &connect, &[]).await, |state| {
        state.limits(limits())
    })
    .await;
    let mut stream = server
        .open_stream(HOST, "/v1/data/listen/d1?query=*", &[])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    // Heartbeats keep coming for several times the limit.
    let mut events = 0;
    let until = Instant::now() + STALL * 4;
    while Instant::now() < until {
        let event = stream.next_event(STALL * 10).await;
        assert!(
            event.is_some(),
            "the listener stream ended after {events} events"
        );
        events += 1;
    }
    assert!(events >= 4, "{events}");
}
