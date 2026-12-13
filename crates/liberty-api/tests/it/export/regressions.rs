//! Senior audit regression tests for `/data/export`: pretty-printed stored
//! bodies, malformed `Authorization`, `$identity`/`identity()` read grants,
//! and end-to-end cursor resumption across residual-denied pages.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_auth::{AnyOf, Authenticator, SessionAuthenticator, TokenAuthenticator};
use liberty_core::{AuthLimits, RequestLimits};
use liberty_testkit::{builder_with_store, spawn_server};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{
    BASE, HOST, create_role, create_session, get_export, grant_server, line_ids, ndjson_lines,
};
use crate::data::lake;

#[sqlx::test]
async fn pretty_printed_body_streams_as_one_ndjson_line_preserving_key_order_and_escapes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(
        pool,
        &connect,
        &[r#"{"_id":"pretty-1","_type":"article","body":"placeholder"}"#],
    )
    .await;
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(connect)
        .await
        .unwrap();
    let pretty_body = "{\r\n  \"z\": 1,\n  \"_id\": \"pretty-1\",\r\n  \"_type\": \"article\",\n  \"_rev\": \"r1\",\n  \"_createdAt\": \"2026-01-01T00:00:00Z\",\n  \"_updatedAt\": \"2026-01-01T00:00:00Z\",\n  \"text\": \"line1\\nline2\\r\\nline3\",\n  \"a\": 2\r\n}";
    sqlx::query("UPDATE public.documents SET body = $1 WHERE id = 'pretty-1'")
        .bind(pretty_body)
        .execute(&db)
        .await
        .unwrap();

    let server = lake::server(store).await;
    let (status, content_type, body) = get_export(&server, HOST, BASE, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));

    let raw_lines: Vec<&str> = body.lines().collect();
    assert_eq!(
        raw_lines.len(),
        1,
        "pretty-printed document must be emitted as a single NDJSON line: {body:?}"
    );
    assert!(
        !raw_lines[0].contains('\r'),
        "NDJSON line must not contain raw CR: {body:?}"
    );
    let z_pos = raw_lines[0].find(r#""z""#).unwrap();
    let a_pos = raw_lines[0].find(r#""a""#).unwrap();
    assert!(
        z_pos < a_pos,
        "key order must survive newline stripping: {}",
        raw_lines[0]
    );

    let parsed: Value = serde_json::from_str(raw_lines[0]).expect("valid single-line JSON");
    assert_eq!(parsed["_id"], "pretty-1");
    assert_eq!(parsed["text"], "line1\nline2\r\nline3");
}

#[sqlx::test]
async fn malformed_authorization_header_returns_400_boom_without_error_field(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let server = lake::server(store).await;

    let res = server
        .request("GET", HOST, BASE, &[("authorization", "Basic xyz")])
        .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    let parsed: Value = serde_json::from_slice(&res.body).expect("Boom JSON body");
    assert_eq!(parsed["statusCode"], 400, "{parsed}");
    assert!(
        parsed.get("error").is_none(),
        "malformed Authorization Boom body omits `error`: {parsed}"
    );
    assert!(
        parsed["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{parsed}"
    );
}

#[sqlx::test]
async fn identity_and_identity_fn_read_grants_isolate_users_on_export(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"a-doc-1","_type":"post","author":{"_ref":"u-alice"}}"#,
        r#"{"_id":"a-doc-2","_type":"post","reviewer":"u-alice"}"#,
        r#"{"_id":"b-doc-1","_type":"post","author":{"_ref":"u-bob"}}"#,
        r#"{"_id":"b-doc-2","_type":"post","reviewer":"u-bob"}"#,
        r#"{"_id":"shared-none","_type":"post","author":{"_ref":null}}"#,
    ];
    let store = lake::store(pool, &connect, &docs).await;
    create_role(
        &store,
        "own-or-reviewed",
        r#"[{"filter":"author._ref == $identity || reviewer == identity()","permissions":["read"]}]"#,
    )
    .await;
    let alice = create_session(&store, "u-alice", "own-or-reviewed").await;
    let bob = create_session(&store, "u-bob", "own-or-reviewed").await;
    let server = grant_server(store).await;

    let (status, _, alice_body) = get_export(&server, HOST, BASE, Some(&alice)).await;
    assert_eq!(status, StatusCode::OK, "{alice_body}");
    assert_eq!(line_ids(&ndjson_lines(&alice_body)), ["a-doc-1", "a-doc-2"]);

    let (status, _, bob_body) = get_export(&server, HOST, BASE, Some(&bob)).await;
    assert_eq!(status, StatusCode::OK, "{bob_body}");
    assert_eq!(line_ids(&ndjson_lines(&bob_body)), ["b-doc-1", "b-doc-2"]);
}

#[sqlx::test]
async fn cursor_resumption_across_residual_denied_pages_terminates_cleanly(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"d1","_type":"note","tags":["open"]}"#,
        r#"{"_id":"d2","_type":"note","tags":["secret"]}"#,
        r#"{"_id":"d3","_type":"note","tags":["secret"]}"#,
        r#"{"_id":"d4","_type":"note","tags":["open"]}"#,
    ];
    let store = lake::store(pool, &connect, &docs).await;
    create_role(
        &store,
        "open-notes",
        r#"[{"filter":"\"open\" in tags","permissions":["read"]}]"#,
    )
    .await;
    let token = create_session(&store, "u-resume", "open-notes").await;

    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let auth: Arc<dyn Authenticator> = Arc::new(AnyOf::new(sessions, tokens));

    // Request 1: page_size=2 with tiny window emits d1 + nextCursor(d1).
    let page1_server = spawn_server(
        builder_with_store(store.clone())
            .auth(Arc::clone(&auth))
            .request_limits(RequestLimits {
                export_page_size: NonZeroUsize::new(2).unwrap(),
                export_cursor_window: Duration::from_nanos(1),
                ..RequestLimits::DEFAULT
            })
            .build()
            .unwrap(),
    )
    .await;
    let (status, _, body1) = get_export(
        &page1_server,
        HOST,
        &format!("{BASE}?nextCursor="),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body1}");
    let lines1 = ndjson_lines(&body1);
    assert_eq!(lines1.len(), 2, "{body1}");
    assert_eq!(lines1[0]["_id"], "d1");
    let next_cursor = lines1[1]["nextCursor"].as_str().expect("nextCursor line");

    // Request 2: resume with page_size=2 and normal window — skips denied [d2, d3] page,
    // scans next page [d4], emits d4, and terminates cleanly with no nextCursor!
    let page2_server = spawn_server(
        builder_with_store(store)
            .auth(auth)
            .request_limits(RequestLimits {
                export_page_size: NonZeroUsize::new(2).unwrap(),
                export_cursor_window: Duration::from_secs(30),
                ..RequestLimits::DEFAULT
            })
            .build()
            .unwrap(),
    )
    .await;
    let (status, _, body2) = get_export(
        &page2_server,
        HOST,
        &format!("{BASE}?nextCursor={next_cursor}"),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body2}");
    let lines2 = ndjson_lines(&body2);
    assert_eq!(line_ids(&lines2), ["d4"]);
    assert!(
        lines2.iter().all(|line| line.get("nextCursor").is_none()),
        "final page after residual-denied pages must end with no nextCursor: {body2}"
    );
}
