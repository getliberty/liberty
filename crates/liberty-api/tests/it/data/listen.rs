//! Listen: the opening event, keep-alives, refusals on the stream, the
//! stream ending with its client, and the listener cap it shares with live
//! events (`live`).

use std::time::Duration;

use liberty_core::HttpLimits;
use liberty_testkit::{TEST_LIMITS, TestServer, TestStream};

use http::StatusCode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{HOST, server, server_with, store};

/// Longer than the test keep-alive interval (`TEST_LIMITS`).
pub(super) const WAIT: Duration = Duration::from_secs(3);

/// `(event name, data)` of an SSE block.
pub(super) fn parse(block: &str) -> (String, serde_json::Value) {
    let mut name = String::new();
    let mut data = serde_json::Value::Null;
    for line in block.lines() {
        if let Some(value) = line.strip_prefix("event: ") {
            value.clone_into(&mut name);
        } else if let Some(value) = line.strip_prefix("data: ") {
            data = serde_json::from_str(value).unwrap();
        }
    }
    (name, data)
}

#[sqlx::test]
async fn listen_sends_welcome_then_keepalive(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server
        .open_stream(HOST, "/v1/data/listen/d1?query=*&includeResult=true", &[])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(stream.headers["content-type"], "text/event-stream");
    let (name, data) = parse(&stream.next_event(WAIT).await.unwrap());
    assert_eq!(name, "welcome");
    assert!(
        data["listenerName"].as_str().is_some_and(|n| !n.is_empty()),
        "{data}"
    );
    let keep_alive = stream.next_event(WAIT).await.unwrap();
    assert!(keep_alive.starts_with(':'), "{keep_alive:?}");
}

#[sqlx::test]
async fn listen_resume_of_an_unknown_event_sends_reset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (path, headers) in [
        (
            "/vX/data/listen/d1?query=*&enableResume=true",
            &[("last-event-id", "tx1#a")][..],
        ),
        (
            "/vX/data/listen/d1?query=*&enableResume=true&lastEventId=tx1%23a",
            &[][..],
        ),
    ] {
        let mut stream = server.open_stream(HOST, path, headers).await;
        let (name, data) = parse(&stream.next_event(WAIT).await.unwrap());
        assert_eq!(name, "reset", "{path}");
        assert!(data["listenerName"].is_string(), "{data}");
    }
    // Without `enableResume` the id is not a resume.
    let mut stream = server
        .open_stream(
            HOST,
            "/vX/data/listen/d1?query=*",
            &[("last-event-id", "tx1#a")],
        )
        .await;
    assert_eq!(parse(&stream.next_event(WAIT).await.unwrap()).0, "welcome");
}

#[sqlx::test]
async fn listen_parse_error_is_channel_error(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server
        .open_stream(HOST, "/v1/data/listen/d1?query=*%5B", &[])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    let (name, data) = parse(&stream.next_event(WAIT).await.unwrap());
    assert_eq!(name, "channelError");
    insta::assert_json_snapshot!(data);
    assert_eq!(stream.next_event(WAIT).await, None, "the stream ends");
}

#[sqlx::test]
async fn listen_refusals_are_channel_errors(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (case, path) in [
        ("unknown_parameter", "/v1/data/listen/d1?query=*&foo=1"),
        (
            "bad_visibility",
            "/v1/data/listen/d1?query=*&visibility=soon",
        ),
        ("no_query", "/v1/data/listen/d1"),
        ("missing_dataset", "/v1/data/listen/nope?query=*"),
    ] {
        let mut stream = server.open_stream(HOST, path, &[]).await;
        assert_eq!(stream.status, StatusCode::OK, "{case}");
        let (name, data) = parse(&stream.next_event(WAIT).await.unwrap());
        assert_eq!(name, "channelError", "{case}");
        insta::assert_json_snapshot!(format!("listen_refused_{case}"), data);
    }
}

#[sqlx::test]
async fn listen_bad_credentials_fail_before_the_stream(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/v1/data/listen/d1?query=*";
    let unknown = server
        .request("GET", HOST, path, &[("authorization", "Bearer wrong")])
        .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    let malformed = server
        .request("GET", HOST, path, &[("authorization", "Basic x")])
        .await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn listen_closes_on_client_disconnect(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let mut stream = server
        .open_stream(HOST, "/v1/data/listen/d1?query=*", &[])
        .await;
    assert_eq!(parse(&stream.next_event(WAIT).await.unwrap()).0, "welcome");
    drop(stream);
    // Graceful shutdown waits for every open connection: it finishes only
    // if the listener's stream ended with its client.
    server.shutdown().await;
}

/// Opens a listener, retrying while the server still counts a closed one
/// (it notices a disconnect on its next write, a keep-alive).
async fn open_listener(server: &TestServer, path: &str) -> TestStream {
    for _ in 0..50 {
        let stream = server.open_stream(HOST, path, &[]).await;
        if stream.status == StatusCode::OK {
            return stream;
        }
        assert_eq!(stream.status, StatusCode::SERVICE_UNAVAILABLE);
        drop(stream);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no listener slot became free");
}

#[sqlx::test]
async fn listeners_past_the_cap_are_refused_until_one_closes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const CAP: usize = 2;
    let server = server_with(store(pool, &connect, &[]).await, |state| {
        state.limits(HttpLimits {
            max_listeners: CAP,
            ..TEST_LIMITS
        })
    })
    .await;
    let listen = "/v1/data/listen/d1?query=*";
    let mut open = Vec::new();
    for path in [listen, "/vX/data/live/events/d1"] {
        let mut stream = server.open_stream(HOST, path, &[]).await;
        assert_eq!(stream.status, StatusCode::OK, "{path}");
        assert_eq!(parse(&stream.next_event(WAIT).await.unwrap()).0, "welcome");
        open.push(stream);
    }
    assert_eq!(open.len(), CAP);
    // Listen and live events share the cap.
    for path in [listen, "/vX/data/live/events/d1"] {
        let refused = server.open_stream(HOST, path, &[]).await;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
    let refused = server.get(HOST, listen).await;
    insta::assert_json_snapshot!(refused.json());
    // Ordinary requests are not listeners.
    assert_eq!(
        server.get(HOST, "/v1/data/query/d1?query=1").await.status,
        StatusCode::OK
    );

    drop(open.pop());
    let mut again = open_listener(&server, listen).await;
    assert_eq!(parse(&again.next_event(WAIT).await.unwrap()).0, "welcome");
}

#[sqlx::test]
async fn ping_reports_the_shard(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let data = server.get(HOST, "/v2021-06-07/data/ping/d1").await;
    assert_eq!(data.status, StatusCode::OK);
    assert_eq!(data.headers["x-sanity-shard"], "liberty");
    let api = server.get("localhost", "/v1/ping").await;
    assert_eq!(api.status, StatusCode::OK);
}
