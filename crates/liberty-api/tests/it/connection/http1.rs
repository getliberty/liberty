//! HTTP/1 connections: slow heads, idle keep-alive, trickled bodies,
//! shutdown and the connection cap.

use std::time::Duration;

use http::StatusCode;
use liberty_core::{BodyReadDeadline, HttpLimits};
use liberty_testkit::TEST_LIMITS;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use super::support::{SHORT, WAIT, connect, read_status, read_until_closed, server};

#[tokio::test]
async fn a_half_sent_header_is_closed_after_the_timeout() {
    let server = server(&HttpLimits {
        header_read_timeout: SHORT,
        ..TEST_LIMITS
    })
    .await;
    let mut stream = connect(&server).await;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n")
        .await
        .unwrap();
    let started = Instant::now();
    let answer = read_until_closed(&mut stream).await;
    assert!(started.elapsed() >= SHORT / 2, "closed before the timeout");
    assert!(!answer.contains(" 200 "), "{answer}");
}

#[tokio::test]
async fn an_idle_keep_alive_connection_is_closed() {
    let server = server(&HttpLimits {
        header_read_timeout: SHORT,
        ..TEST_LIMITS
    })
    .await;
    let mut stream = connect(&server).await;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    // The answer, then the close: the connection sat idle past the limit.
    let answer = read_until_closed(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
}

/// A body sent one byte at a time gets 400 at the body deadline, long
/// before the request timeout, and its slot is free again.
#[tokio::test]
async fn a_trickled_body_is_refused_without_holding_a_slot() {
    let limits = HttpLimits {
        body_read: BodyReadDeadline {
            base: SHORT,
            per_mib: SHORT,
        },
        max_concurrent_requests: 1,
        ..TEST_LIMITS
    };
    let server = server(&limits).await;
    let mut stream = connect(&server).await;
    stream
        .write_all(
            b"POST /v2025-02-19/data/query/d1 HTTP/1.1\r\nHost: p1.localhost\r\n\
              Content-Type: application/json\r\nContent-Length: 1000\r\n\r\n{",
        )
        .await
        .unwrap();
    let started = Instant::now();
    let (mut reader, mut writer) = stream.into_split();
    let trickle = tokio::spawn(async move {
        // One byte every 50 ms until the server stops reading.
        while writer.write_all(b" ").await.is_ok() && started.elapsed() < WAIT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let mut status = [0_u8; 12];
    tokio::time::timeout(WAIT, reader.read_exact(&mut status))
        .await
        .expect("an answer before the request timeout")
        .unwrap();
    assert_eq!(
        &status,
        b"HTTP/1.1 400",
        "{}",
        String::from_utf8_lossy(&status)
    );
    assert!(started.elapsed() < limits.request_timeout / 2);
    trickle.abort();

    let mut next = connect(&server).await;
    next.write_all(b"GET /v1/none HTTP/1.1\r\nHost: p1.localhost\r\n\r\n")
        .await
        .unwrap();
    assert_ne!(
        read_status(&mut next).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

/// A body that keeps arriving earns time (size-aware deadline): sent over
/// longer than the base deadline but faster than its allowance, it is read
/// in full instead of being cut at the base.
#[tokio::test]
async fn a_steady_body_earns_time_beyond_the_base_deadline() {
    // Each byte earns 50 ms; one byte every 10 ms stays well ahead.
    let per_byte = Duration::from_millis(50);
    let server = server(&HttpLimits {
        body_read: BodyReadDeadline {
            base: SHORT,
            per_mib: per_byte * (1 << 20),
        },
        ..TEST_LIMITS
    })
    .await;
    let body = format!("{{{}\"query\":\"1\"}}", " ".repeat(80));
    let mut stream = connect(&server).await;
    let head = format!(
        "POST /v2025-02-19/data/query/d1 HTTP/1.1\r\nHost: p1.localhost\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let started = Instant::now();
    for byte in body.as_bytes() {
        stream.write_all(&[*byte]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sent = started.elapsed();
    assert!(sent > SHORT * 2, "the body took {sent:?}");
    let status = read_status(&mut stream).await;
    let answered = started.elapsed();
    assert!(
        answered >= sent,
        "answered at {answered:?}, before the body ended"
    );
    assert_ne!(status, StatusCode::REQUEST_TIMEOUT);
}

/// Shutdown waits for open requests at most `shutdown_grace`: a request
/// whose body never ends does not keep the server running.
#[tokio::test]
async fn shutdown_closes_what_is_still_open_after_the_grace() {
    let server = server(&HttpLimits {
        shutdown_grace: SHORT,
        ..TEST_LIMITS
    })
    .await;
    let mut stream = connect(&server).await;
    stream
        .write_all(
            b"POST /v2025-02-19/data/query/d1 HTTP/1.1\r\nHost: p1.localhost\r\n\
              Content-Type: application/json\r\nContent-Length: 1000\r\n\r\n{",
        )
        .await
        .unwrap();
    // Let the request reach its handler before the signal.
    tokio::time::sleep(SHORT / 3).await;
    let started = Instant::now();
    server.shutdown().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= SHORT / 2,
        "did not wait for the request: {elapsed:?}"
    );
    assert!(elapsed < SHORT * 5, "waited past the grace: {elapsed:?}");
    read_until_closed(&mut stream).await;
}

/// At the connection cap the server stops accepting: the next connection
/// is served only once an open one closes.
#[tokio::test]
async fn the_connection_cap_holds_new_connections_until_one_closes() {
    let server = server(&HttpLimits {
        max_connections: 1,
        ..TEST_LIMITS
    })
    .await;
    let health = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut first = connect(&server).await;
    first.write_all(health).await.unwrap();
    assert_eq!(read_status(&mut first).await, StatusCode::OK);
    let mut second = connect(&server).await;
    second.write_all(health).await.unwrap();
    let mut byte = [0_u8; 1];
    let early = tokio::time::timeout(SHORT, second.read(&mut byte)).await;
    assert!(early.is_err(), "served above the cap: {early:?}");
    drop(first);
    assert_eq!(read_status(&mut second).await, StatusCode::OK);
}
