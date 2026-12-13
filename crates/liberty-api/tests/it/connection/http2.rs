//! Connections before and after the protocol is known, and HTTP/2's
//! limits (security audit 2026-12-03, SEC-2, review round 1): a silent,
//! partial-preface or idle HTTP/2 connection is closed within its timeout,
//! and the server announces and enforces its HTTP/2 bounds.

use std::time::Duration;

use http::StatusCode;
use liberty_core::HttpLimits;
use liberty_testkit::TEST_LIMITS;
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;

use super::support::{SHORT, connect, read_until_closed, server};

/// The HTTP/2 connection preface (RFC 9113 §3.4).
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// An empty SETTINGS frame: length 0, type 4, no flags, stream 0.
const EMPTY_SETTINGS: &[u8] = &[0, 0, 0, 4, 0, 0, 0, 0, 0];

/// Limits with every connection timeout at [`SHORT`].
fn short_timeouts() -> HttpLimits {
    HttpLimits {
        header_read_timeout: SHORT,
        connection_idle_timeout: SHORT,
        http2_keep_alive_timeout: SHORT,
        ..TEST_LIMITS
    }
}

/// Sends `bytes`, then asserts the server closes the connection after
/// about [`SHORT`] (not before half of it, and well before 5× it).
async fn closed_after_short(bytes: &[u8]) {
    let server = server(&short_timeouts()).await;
    let mut stream = connect(&server).await;
    stream.write_all(bytes).await.unwrap();
    let started = Instant::now();
    read_until_closed(&mut stream).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= SHORT / 2,
        "closed before the timeout: {elapsed:?}"
    );
    assert!(elapsed < SHORT * 5, "closed late: {elapsed:?}");
}

#[tokio::test]
async fn a_silent_connection_is_closed() {
    closed_after_short(b"").await;
}

#[tokio::test]
async fn a_partial_http2_preface_is_closed() {
    closed_after_short(&PREFACE[..16]).await;
}

#[tokio::test]
async fn an_idle_http2_connection_is_closed() {
    let mut hello = PREFACE.to_vec();
    hello.extend_from_slice(EMPTY_SETTINGS);
    closed_after_short(&hello).await;
}

/// An HTTP/2 connection that has a request open is not idle.
#[tokio::test]
async fn an_http2_connection_with_traffic_stays_open() {
    let server = server(&short_timeouts()).await;
    let (mut client, connection) = h2::client::handshake(connect(&server).await).await.unwrap();
    let driver = tokio::spawn(connection);
    for _ in 0..3 {
        assert_eq!(get(&mut client, "/health", &[]).await, Ok(StatusCode::OK));
        tokio::time::sleep(SHORT / 2).await;
    }
    assert!(!driver.is_finished());
}

/// A client that never opens its flow-control window (initial window 0)
/// and keeps answering PINGs loses its connection after
/// `response_write_stall`, so at a cap of 1 the next client is served.
#[tokio::test]
async fn a_zero_window_http2_client_is_dropped_and_frees_the_cap() {
    let server = server(&HttpLimits {
        max_connections: 1,
        response_write_stall: SHORT,
        http2_keep_alive_interval: SHORT / 3,
        ..TEST_LIMITS
    })
    .await;
    let (mut client, connection) = h2::client::Builder::new()
        .initial_window_size(0)
        .handshake::<_, axum::body::Bytes>(connect(&server).await)
        .await
        .unwrap();
    let driver = tokio::spawn(connection);
    let request = http::Request::get("http://localhost/health")
        .body(())
        .unwrap();
    let (response, _body) = client.send_request(request, true).unwrap();
    let started = Instant::now();
    // The head is not flow-controlled; the body never fits a zero window.
    assert_eq!(response.await.unwrap().status(), StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), driver)
        .await
        .expect("the server drops the stalled connection")
        .unwrap()
        .unwrap_or_else(|error| assert!(error.is_io() || error.is_go_away(), "{error}"));
    let elapsed = started.elapsed();
    assert!(
        elapsed >= SHORT / 2,
        "dropped before the limit: {elapsed:?}"
    );
    assert!(elapsed < SHORT * 10, "dropped late: {elapsed:?}");
    let (mut next, connection) = h2::client::handshake(connect(&server).await).await.unwrap();
    tokio::spawn(connection);
    assert_eq!(get(&mut next, "/health", &[]).await, Ok(StatusCode::OK));
}

/// The server announces its stream limit and refuses an oversized header
/// list.
#[tokio::test]
async fn http2_limits_are_announced_and_enforced() {
    let server = server(&HttpLimits {
        http2_max_concurrent_streams: 3,
        http2_max_header_list_bytes: 4096,
        ..TEST_LIMITS
    })
    .await;
    let (mut client, connection) = h2::client::handshake(connect(&server).await).await.unwrap();
    tokio::spawn(connection);
    assert_eq!(get(&mut client, "/health", &[]).await, Ok(StatusCode::OK));
    assert_eq!(client.current_max_send_streams(), 3);
    let big = "x".repeat(8192);
    let refused = get(&mut client, "/health", &[("x-big", &big)]).await;
    assert_ne!(refused, Ok(StatusCode::OK), "{refused:?}");
    assert_eq!(get(&mut client, "/health", &[]).await, Ok(StatusCode::OK));
}

/// `GET path` on `localhost` over `client`: the status, or the reason of
/// the stream error.
async fn get(
    client: &mut h2::client::SendRequest<axum::body::Bytes>,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<StatusCode, Option<h2::Reason>> {
    let mut request = http::Request::get(format!("http://localhost{path}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let ready = client.clone().ready().await.map_err(|e| e.reason())?;
    *client = ready;
    let (response, _body) = client
        .send_request(request.body(()).unwrap(), true)
        .map_err(|e| e.reason())?;
    let response = tokio::time::timeout(Duration::from_secs(5), response)
        .await
        .expect("an answer in time")
        .map_err(|e| e.reason())?;
    Ok(response.status())
}
