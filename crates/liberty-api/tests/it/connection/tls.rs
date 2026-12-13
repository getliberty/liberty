//! The server's own TLS (`Transport::Tls`): browsers get HTTP/2 by ALPN,
//! and a TLS connection is bounded like a plain one.
//!
//! Regression guard: over HTTP/1.1 Studio's listen streams fill a
//! browser's connections and Studio hangs; over HTTP/2 they share one
//! connection (decision 2026-12-06-native-tls-and-http2).

use std::sync::Arc;

use http::StatusCode;
use http_body_util::BodyExt as _;
use liberty_core::HttpLimits;
use liberty_testkit::{
    STREAMS_PAST_HTTP1_CAP, TEST_LIMITS, TestTls, builder_with_store, offline_builder,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

use super::support::{SHORT, WAIT};
use crate::data::lake::{ADMIN, ADMIN_TOKEN, HOST, TestTokens, store};
use crate::tls_client::{self, get, tls_server};

#[sqlx::test]
async fn h2_carries_many_listen_streams_and_a_query_over_one_connection(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let state = builder_with_store(store(pool, &connect, &[]).await)
        .auth(Arc::new(TestTokens(&[ADMIN_TOKEN])))
        .build()
        .unwrap();
    let (server, tls) = tls_server(state).await;
    let sender = tls_client::h2(&server, &tls, HOST).await;

    // Every stream stays open (held in `open`) while the next one starts.
    let mut open = Vec::new();
    for _ in 0..STREAMS_PAST_HTTP1_CAP {
        let listen = get(HOST, "/v1/data/listen/d1?query=*", &[ADMIN]);
        let response = timeout(WAIT, sender.clone().send_request(listen))
            .await
            .expect("a listen stream opens while the others stay open")
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body();
        let welcome = timeout(WAIT, body.frame())
            .await
            .expect("the welcome event arrives")
            .unwrap()
            .unwrap();
        let welcome = String::from_utf8(welcome.into_data().unwrap().to_vec()).unwrap();
        assert!(welcome.contains("event: welcome"), "{welcome}");
        open.push(body);
    }
    let query = get(HOST, "/v1/data/query/d1?query=count(*)", &[ADMIN]);
    let response = timeout(WAIT, sender.clone().send_request(query))
        .await
        .expect("a query is answered beside the open streams")
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["result"], 0, "{body}");
}

/// A `Host` header that contradicts `:authority` is refused, so no layer
/// routes by one host and another by the other.
#[tokio::test]
async fn a_host_header_contradicting_the_authority_is_a_bad_request() {
    let (server, tls) = tls_server(offline_builder().build().unwrap()).await;
    let sender = tls_client::h2(&server, &tls, "p1.localhost").await;

    let request = get("p1.localhost", "/v1/users/me", &[("host", "p2.localhost")]);
    let response = sender.clone().send_request(request);
    let response = timeout(WAIT, response).await.unwrap().unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// A client offering only HTTP/1.1 gets HTTP/1.1.
#[tokio::test]
async fn an_http1_only_client_gets_http1() {
    let (server, tls) = tls_server(offline_builder().build().unwrap()).await;

    let stream = tls_client::connect(&server, tls.client_config(), "localhost", &[b"http/1.1"])
        .await
        .unwrap();

    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
}

/// A client that never finishes its handshake loses its connection after
/// `header_read_timeout`, like one that never sends a request head.
#[tokio::test]
async fn a_silent_tls_client_is_closed_after_the_header_timeout() {
    let limits = HttpLimits {
        header_read_timeout: SHORT,
        ..TEST_LIMITS
    };
    let (server, _tls) = tls_server(offline_builder().limits(limits).build().unwrap()).await;
    let mut silent = TcpStream::connect(server.addr()).await.unwrap();
    let started = Instant::now();

    super::support::read_until_closed(&mut silent).await;

    let elapsed = started.elapsed();
    assert!(
        elapsed >= SHORT / 2,
        "closed before the timeout: {elapsed:?}"
    );
    assert!(elapsed < SHORT * 5, "closed late: {elapsed:?}");
}

/// A failed handshake (not TLS at all, or a client that does not trust
/// the certificate) closes that connection only; the server serves on.
#[tokio::test]
async fn a_failed_handshake_leaves_the_server_serving() {
    let (server, tls) = tls_server(offline_builder().build().unwrap()).await;
    let mut plain = TcpStream::connect(server.addr()).await.unwrap();
    plain
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    super::support::read_until_closed(&mut plain).await;
    let stranger = TestTls::new(&["localhost"]).client_config();
    let refused = tls_client::connect(&server, stranger, "localhost", &[b"h2"]).await;
    assert!(
        refused.is_err(),
        "a client that does not trust the certificate"
    );

    let sender = tls_client::h2(&server, &tls, "localhost").await;
    let response = sender
        .clone()
        .send_request(get("localhost", "/health", &[]));
    let response = timeout(WAIT, response).await.unwrap().unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}
