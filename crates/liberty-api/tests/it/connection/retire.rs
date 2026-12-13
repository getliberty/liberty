//! A connection is retired at `max_connection_age` or
//! `max_requests_per_connection` (review R5 rounds 4 and 5).
//!
//! The pinning probe is an HTTP/2 client that never opens its window (1
//! byte), with 20 small responses (one chunk each, so their bodies end as
//! soon as hyper takes them and no stall rule sees them) and a `/health`
//! request every 200 ms, so the connection is never idle: it is closed
//! `shutdown_grace` after its last body ended.
//!
//! A healthy reader (twice the minimum rate) fetching 4 MiB across its
//! connection's retirement gets every byte, over HTTP/1 and HTTP/2; a
//! listener's stream ends cleanly at retirement, so it cannot hold the
//! connection open.

use std::num::NonZeroU32;
use std::time::Duration;

use http::StatusCode;
use liberty_core::{HttpLimits, MinResponseRate};
use liberty_testkit::{TEST_LIMITS, TestServer};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;

use super::stall::{BIG, RATE, WAIT, big_path, get, http2, text_server};
use crate::data::lake::HOST;

/// About the size of the probe's responses: one chunk.
const SMALL: usize = 8 << 10;

/// The probe's small responses.
const STREAMS: usize = 20;

/// The probe's `/health` interval.
const HEALTH_EVERY: Duration = Duration::from_millis(200);

/// The grace a retired connection has.
const GRACE: Duration = Duration::from_millis(500);

/// What a loaded machine may add to the bound.
const SLACK: Duration = Duration::from_secs(2);

/// Copies of the large string the healthy reader fetches (4 MiB).
const COPIES: usize = 4;

/// The healthy reader's pace: twice the minimum rate.
const HEALTHY_PER_SECOND: u64 = RATE.bytes_per_second.get() * 2;

/// The age at which the healthy reader's connection is retired, well
/// before its response ends.
const AGE: Duration = Duration::from_secs(1);

/// Limits under which only retiring can close the probe's connection.
fn limits(age: Duration, requests: u32) -> HttpLimits {
    HttpLimits {
        min_response_rate: MinResponseRate::Disabled,
        ..healthy_limits(age, requests)
    }
}

/// The retiring limits with the minimum rate enforced.
fn healthy_limits(age: Duration, requests: u32) -> HttpLimits {
    HttpLimits {
        response_write_stall: Duration::from_secs(600),
        min_response_rate: MinResponseRate::Enforced(RATE),
        connection_idle_timeout: Duration::from_secs(600),
        max_connection_age: age,
        max_requests_per_connection: NonZeroU32::new(requests).unwrap(),
        shutdown_grace: GRACE,
        ..TEST_LIMITS
    }
}

/// Runs the probe against `server`: how long its connection stayed open.
async fn probe(server: &TestServer) -> Duration {
    let started = Instant::now();
    let (mut client, mut driver) = http2(server, 1).await;
    let mut pending = Vec::new();
    for _ in 0..STREAMS {
        pending.push(client.send_request(get(&big_path(1)), true).unwrap());
    }
    let mut health = tokio::time::interval(HEALTH_EVERY);
    let ended = loop {
        tokio::select! {
            ended = &mut driver => break ended,
            _ = health.tick() => {
                // Refused once the server has sent GOAWAY.
                if let Ok(sent) = client.send_request(get("/health"), true) {
                    pending.push(sent);
                }
                assert!(started.elapsed() < WAIT, "still open after {WAIT:?}");
            }
        }
    };
    if let Err(error) = ended.unwrap() {
        assert!(error.is_io() || error.is_go_away(), "{error}");
    }
    started.elapsed()
}

#[sqlx::test]
async fn a_connection_is_closed_after_its_maximum_age_and_the_grace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let age = Duration::from_secs(1);
    let server = text_server(pool, connect, SMALL, &limits(age, 1000)).await;
    let open = probe(&server).await;
    assert!(open >= age, "closed after {open:?}");
    assert!(open < age + GRACE + SLACK, "closed after {open:?}");
}

#[sqlx::test]
async fn a_connection_is_closed_after_its_maximum_requests_and_the_grace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // The 20 small responses and five /health requests.
    let requests = 25;
    let hour = Duration::from_secs(3600);
    let server = text_server(pool, connect, SMALL, &limits(hour, requests)).await;
    let open = probe(&server).await;
    let bound = HEALTH_EVERY * 5 + GRACE + SLACK;
    assert!(open < bound, "closed after {open:?}");
}

/// When a reader at [`HEALTHY_PER_SECOND`] that started at `started` has
/// read `bytes`: a schedule, so the client's own delays do not add up.
fn due(started: Instant, bytes: usize) -> Instant {
    started + Duration::from_micros(bytes as u64 * 1_000_000 / HEALTHY_PER_SECOND)
}

#[sqlx::test]
async fn a_healthy_http2_reader_gets_every_byte_across_retirement(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = text_server(pool, connect, BIG, &healthy_limits(AGE, 1000)).await;
    let started = Instant::now();
    let (mut client, driver) = http2(&server, 64 << 10).await;
    let (response, _) = client.send_request(get(&big_path(COPIES)), true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut received = 0;
    while let Some(data) = body.data().await {
        let data = data.unwrap_or_else(|error| panic!("cut after {received} bytes: {error}"));
        received += data.len();
        tokio::time::sleep_until(due(started, received)).await;
        body.flow_control().release_capacity(data.len()).unwrap();
    }
    assert!(received > BIG * COPIES, "{received}");
    assert!(started.elapsed() > AGE * 2, "retired after the response");
    // Retired: closed once its last body ended and the grace passed.
    let ended = tokio::time::timeout(GRACE + SLACK, driver).await;
    let ended = ended.expect("the retired connection closes").unwrap();
    if let Err(error) = ended {
        assert!(error.is_io() || error.is_go_away(), "{error}");
    }
}

#[sqlx::test]
async fn a_healthy_http1_reader_gets_every_byte_across_retirement(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = text_server(pool, connect, BIG, &healthy_limits(AGE, 1000)).await;
    let started = Instant::now();
    let addr = server.base_url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    // Keep-alive: only retiring closes the connection after the response.
    let path = big_path(COPIES);
    let request = format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut received = Vec::new();
    let mut chunk = vec![0_u8; 16 << 10];
    loop {
        let read = tokio::time::timeout(WAIT, stream.read(&mut chunk))
            .await
            .expect("data keeps coming, then the connection closes")
            .unwrap_or_else(|error| panic!("cut after {} bytes: {error}", received.len()));
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
        tokio::time::sleep_until(due(started, received.len())).await;
    }
    assert!(received.starts_with(b"HTTP/1.1 200"));
    assert!(received.len() > BIG * COPIES, "{}", received.len());
    // The whole body: JSON with a length, or a chunked body's last chunk.
    assert!(
        received.ends_with(b"}") || received.ends_with(b"0\r\n\r\n"),
        "cut: {:?}",
        String::from_utf8_lossy(&received[received.len() - 16..])
    );
    assert!(started.elapsed() > AGE * 2, "retired after the response");
}

/// A listener stream of the dataset.
const LISTEN: &str = "/v1/data/listen/d1?query=*";

#[sqlx::test]
async fn a_listener_ends_cleanly_when_its_http2_connection_retires(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = text_server(pool, connect, SMALL, &healthy_limits(AGE, 1000)).await;
    let started = Instant::now();
    let (mut client, driver) = http2(&server, 64 << 10).await;
    let (response, _) = client.send_request(get(LISTEN), true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut frames = 0;
    while let Some(data) = tokio::time::timeout(WAIT, body.data()).await.unwrap() {
        let data = data.unwrap_or_else(|error| panic!("reset after {frames} frames: {error}"));
        body.flow_control().release_capacity(data.len()).unwrap();
        frames += 1;
        // Keep-alives come every 200 ms: only retiring ends the stream.
        let open = started.elapsed();
        assert!(open < AGE + GRACE + SLACK, "still open after {open:?}");
    }
    assert!(started.elapsed() >= AGE, "ended before retiring");
    let ended = tokio::time::timeout(AGE + GRACE + SLACK, driver).await;
    let ended = ended.expect("the retired connection closes").unwrap();
    if let Err(error) = ended {
        assert!(error.is_io() || error.is_go_away(), "{error}");
    }
    let open = started.elapsed();
    assert!(open < AGE + GRACE + SLACK, "closed after {open:?}");
}

#[sqlx::test]
async fn a_listener_ends_cleanly_when_its_http1_connection_retires(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = text_server(pool, connect, SMALL, &healthy_limits(AGE, 1000)).await;
    let started = Instant::now();
    let addr = server.base_url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {LISTEN} HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut received = Vec::new();
    let read = tokio::time::timeout(AGE + SLACK, stream.read_to_end(&mut received)).await;
    read.expect("the retired connection closes").unwrap();
    assert!(received.starts_with(b"HTTP/1.1 200"));
    // The chunked body ended with its last chunk, after a whole event.
    assert!(
        received.ends_with(b"\n\n\r\n0\r\n\r\n"),
        "{:?}",
        String::from_utf8_lossy(&received[received.len().saturating_sub(32)..])
    );
    assert!(started.elapsed() >= AGE, "ended before retiring");
}
