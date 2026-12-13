//! Cursor pagination, empty-dataset, residual-batch, 524-timeout and
//! mid-stream error tests for `/data/export`.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_auth::{AnyOf, Authenticator, SessionAuthenticator, TokenAuthenticator};
use liberty_core::{AclMode, AuthLimits, DatasetScope, RequestLimits};
use liberty_store::DocumentBody;
use liberty_testkit::{builder_with_store, spawn_server};
use liberty_wire::ExportCursor;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BASE, HOST, create_role, create_session, get_export, line_ids, ndjson_lines};
use crate::data::lake;

#[sqlx::test]
async fn empty_dataset_returns_200_empty_in_full_and_cursor_modes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let server = lake::server_with(store, |state| {
        state.request_limits(RequestLimits {
            export_cursor_window: Duration::ZERO,
            ..RequestLimits::DEFAULT
        })
    })
    .await;

    for path in [BASE, &format!("{BASE}?nextCursor=")] {
        let (status, content_type, body) = get_export(&server, HOST, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));
        assert!(
            body.is_empty(),
            "{path}: expected empty stream, got {body:?}"
        );
    }
}

#[sqlx::test]
async fn cursor_mode_paginates_in_byte_order_and_handles_exact_page_boundary(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"Z-doc","_type":"item"}"#,
        r#"{"_id":"a-doc","_type":"item"}"#,
        r#"{"_id":"b-doc","_type":"item"}"#,
        r#"{"_id":"drafts.a-doc","_type":"item"}"#,
        r#"{"_id":"_.sys.1","_type":"item"}"#,
    ];
    let store = lake::store(pool, &connect, &docs).await;
    let server = lake::server_with(store.clone(), |state| {
        state.request_limits(RequestLimits {
            export_page_size: NonZeroUsize::new(2).unwrap(),
            export_cursor_window: Duration::from_nanos(1),
            ..RequestLimits::DEFAULT
        })
    })
    .await;

    let mut collected_ids = Vec::new();
    let mut cursor = String::new();
    let mut pages_seen = 0;

    loop {
        pages_seen += 1;
        assert!(pages_seen <= 5, "cursor pagination did not terminate");
        let path = format!("{BASE}?nextCursor={cursor}");
        let (status, content_type, body) =
            get_export(&server, HOST, &path, Some("admin-token")).await;
        assert_eq!(status, StatusCode::OK, "page {pages_seen}: {body}");
        assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));
        let mut lines = ndjson_lines(&body);
        let next = lines
            .last()
            .and_then(|line| line.get("nextCursor"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if next.is_some() {
            lines.pop();
        }
        assert!(!lines.is_empty(), "page {pages_seen} must emit documents");
        for doc in &lines {
            collected_ids.push(doc["_id"].as_str().unwrap().to_owned());
        }
        match next {
            Some(next_cursor) => cursor = next_cursor,
            None => break,
        }
    }

    assert_eq!(pages_seen, 3, "5 docs at page_size=2 must take 3 pages");
    // ASCII / COLLATE "C" byte order: 'Z' (0x5A) < '_' (0x5F) < 'a' (0x61) < 'b' < 'd'
    assert_eq!(
        collected_ids,
        ["Z-doc", "_.sys.1", "a-doc", "b-doc", "drafts.a-doc"]
    );

    // Exact page boundary: dataset `exact` has 2 docs with page_size=2;
    // lookahead proves 0 remaining rows so no bogus nextCursor line is emitted.
    let exact_scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "exact".parse().unwrap(),
    };
    lake::dataset_in(&store, &exact_scope, AclMode::Public).await;
    let exact_handle = store.dataset(&exact_scope).await.unwrap();
    let exact_docs: Vec<Result<_, std::convert::Infallible>> = [
        r#"{"_id":"e1","_type":"item"}"#,
        r#"{"_id":"e2","_type":"item"}"#,
    ]
    .iter()
    .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
    .collect();
    store
        .import(&exact_handle, exact_docs, "seed")
        .await
        .unwrap();

    let (status, _, body) = get_export(
        &server,
        HOST,
        "/v2025-02-19/data/export/exact?nextCursor=",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lines = ndjson_lines(&body);
    assert_eq!(line_ids(&lines), ["e1", "e2"]);
    assert!(
        lines.iter().all(|line| line.get("nextCursor").is_none()),
        "exact page boundary must not emit a bogus nextCursor: {body}"
    );
}

#[sqlx::test]
async fn residual_grant_skips_denied_batch_without_leaking_ids_and_returns_524_on_timeout(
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
    let token = create_session(&store, "u-notes", "open-notes").await;

    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let auth: Arc<dyn Authenticator> = Arc::new(AnyOf::new(sessions, tokens));

    // Full mode with page_size=1: skips entirely denied pages [d2], [d3] and emits [d1, d4].
    let full_server = spawn_server(
        builder_with_store(store.clone())
            .auth(Arc::clone(&auth))
            .request_limits(RequestLimits {
                export_page_size: NonZeroUsize::new(1).unwrap(),
                export_cursor_window: Duration::from_secs(30),
                ..RequestLimits::DEFAULT
            })
            .build()
            .unwrap(),
    )
    .await;
    let (status, _, body) = get_export(&full_server, HOST, BASE, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(line_ids(&ndjson_lines(&body)), ["d1", "d4"]);

    // Cursor mode with tiny window + page_size=2: page 1 emits d1 and cursor MUST encode d1
    // (never ungranted d2!).
    let paged_server = spawn_server(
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
    let (status, _, body) = get_export(
        &paged_server,
        HOST,
        &format!("{BASE}?nextCursor="),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lines = ndjson_lines(&body);
    assert_eq!(lines.len(), 2, "{body}");
    assert_eq!(lines[0]["_id"], "d1");
    let next_cursor = lines[1]["nextCursor"].as_str().unwrap();
    let decoded = ExportCursor::decode(next_cursor).unwrap();
    assert_eq!(
        decoded.id().to_string(),
        "d1",
        "nextCursor must encode last emitted id, never an ungranted scanned id"
    );

    // 524 timeout: start cursor after d1 (`d2` is denied by residual grant, page_size=1,
    // export_cursor_window = ZERO) so window expires with 0 docs emitted while rows remain.
    let timeout_server = spawn_server(
        builder_with_store(store)
            .auth(auth)
            .request_limits(RequestLimits {
                export_page_size: NonZeroUsize::new(1).unwrap(),
                export_cursor_window: Duration::ZERO,
                ..RequestLimits::DEFAULT
            })
            .build()
            .unwrap(),
    )
    .await;
    let (status, _, body) = get_export(
        &timeout_server,
        HOST,
        &format!("{BASE}?nextCursor={next_cursor}"),
        Some(&token),
    )
    .await;
    assert_eq!(status.as_u16(), 524, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("524 Boom JSON body");
    assert_eq!(parsed["statusCode"], 524, "{parsed}");
    assert_eq!(parsed["error"], "A Timeout Occurred", "{parsed}");
    assert!(
        parsed["message"].as_str().is_some_and(|m| !m.is_empty()),
        "524 Boom body must carry a non-empty message: {parsed}"
    );
}

#[sqlx::test]
async fn mid_stream_failure_after_200_emits_internal_error_line(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"m1","_type":"item"}"#,
        r#"{"_id":"m2","_type":"item"}"#,
    ];
    let store = lake::store(pool, &connect, &docs).await;
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(connect)
        .await
        .unwrap();
    // Corrupt page 2's stored JSON text while keeping `{...}` check satisfied.
    sqlx::query("UPDATE public.documents SET body = '{corrupt}' WHERE id = 'm2'")
        .execute(&db)
        .await
        .unwrap();

    let server = lake::server_with(store, |state| {
        state.request_limits(RequestLimits {
            export_page_size: NonZeroUsize::new(1).unwrap(),
            ..RequestLimits::DEFAULT
        })
    })
    .await;

    let (status, content_type, body) = get_export(&server, HOST, BASE, Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type.as_deref(), Some("application/x-ndjson"));
    let lines = ndjson_lines(&body);
    assert_eq!(lines.len(), 2, "{body}");
    assert_eq!(lines[0]["_id"], "m1");
    assert_eq!(
        lines[1],
        json!({
            "error": {
                "type": "internalError",
                "description": "Internal server error",
            }
        })
    );
}
