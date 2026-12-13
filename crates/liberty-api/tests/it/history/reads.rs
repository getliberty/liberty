//! Events and documents at a revision; who may read history.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{LIFE, get, lake, lines, stable};

const EVENTS: &str = "/v2025-02-19/data/history/d1/events/documents";
const DOCUMENTS: &str = "/v2025-02-19/data/history/d1/documents";

/// The body of an admin `GET path` that answered 200.
async fn ok(server: &liberty_testkit::TestServer, path: &str) -> Value {
    let (status, body) = get(server, path, true).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

#[sqlx::test]
async fn events_documents_shape(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let published = ok(&server, &format!("{EVENTS}/a?limit=50")).await;
    insta::assert_json_snapshot!(stable(published));
    let draft = ok(&server, &format!("{EVENTS}/drafts.a?limit=50")).await;
    let kinds: Vec<_> = draft["events"]["drafts.a"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["type"].clone())
        .collect();
    assert_eq!(
        kinds,
        [
            json!("publishDocumentVersion"),
            json!("createDocumentVersion")
        ]
    );
}

/// Pages are newest first; `nextCursor` reaches the older ones and is
/// `""` on the last.
#[sqlx::test]
async fn events_pages_follow_next_cursor(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let first = ok(&server, &format!("{EVENTS}/drafts.a?limit=1")).await;
    assert_eq!(
        first["events"]["drafts.a"][0]["type"],
        "publishDocumentVersion"
    );
    let cursor = first["nextCursor"].as_str().unwrap();
    assert_ne!(cursor, "", "a later page exists");
    let next = ok(
        &server,
        &format!("{EVENTS}/drafts.a?limit=1&nextCursor={cursor}"),
    )
    .await;
    assert_eq!(
        next["events"]["drafts.a"][0]["type"],
        "createDocumentVersion"
    );
    assert_eq!(next["nextCursor"], "");
    let bad = format!("{EVENTS}/drafts.a?nextCursor=x");
    assert_eq!(get(&server, &bad, true).await.0, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn documents_at_a_revision(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let at = |rev: &str| format!("{DOCUMENTS}/a,drafts.a,versions.r1.a?revision={rev}");
    let before = ok(&server, &at("tx2")).await;
    assert_eq!(
        stable_doc(&before),
        json!([{"_id": "drafts.a", "_rev": "tx2", "n": 2}])
    );
    let after = ok(&server, &at("tx3")).await;
    assert_eq!(
        stable_doc(&after),
        json!([{"_id": "a", "_rev": "tx3", "n": 2}])
    );
    let unknown = ok(&server, &at("nope")).await;
    assert_eq!(unknown, json!({"documents": []}));
}

/// `_id`, `_rev` and `n` of each document (the rest is stamped).
fn stable_doc(body: &Value) -> Value {
    body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| json!({"_id": doc["_id"], "_rev": doc["_rev"], "n": doc["n"]}))
        .collect()
}

/// The hosted API takes `limit` 1-100 and answers 400
/// `httpInvalidQueryParamsError` otherwise; an id that never existed has no
/// key under `events` (fixture `history-events`).
#[sqlx::test]
async fn events_limit_range_and_unknown_id(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    for limit in ["0", "101", "100000"] {
        let (status, body) = get(&server, &format!("{EVENTS}/a?limit={limit}"), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{limit}: {body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"]["type"], "httpInvalidQueryParamsError");
        assert_eq!(
            body["error"]["description"],
            "limit must be between 1 and 100"
        );
    }
    let missing = ok(&server, &format!("{EVENTS}/missing?limit=100")).await;
    assert_eq!(missing, json!({"events": {}, "nextCursor": ""}));
}

#[sqlx::test]
async fn documents_params_mutually_exclusive_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    for query in [
        "",
        "?revision=tx1&lastRevision=true",
        "?revision=tx1&time=2020-01-01T00:00:00Z",
    ] {
        let (status, body) = get(&server, &format!("{DOCUMENTS}/a{query}"), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }
}

/// `time=` (Studio's legacy timeline and restore): each id as the last
/// transaction committed at or before the instant left it, the instant as
/// the log reports it (a transaction's `timestamp`). The round trip relies
/// on that text keeping microseconds, as `committed_at` stores them (OQ-34).
#[sqlx::test]
async fn documents_at_a_time(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let log = "/v2025-02-19/data/history/d1/transactions/drafts.a,a?excludeContent=true";
    let (_, body) = get(&server, log, true).await;
    let stamp = |txn: &str| {
        let line = lines(&body).into_iter().find(|line| line["id"] == txn);
        line.unwrap()["timestamp"].as_str().unwrap().to_owned()
    };
    let at = |time: &str| format!("{DOCUMENTS}/a,drafts.a?time={time}");
    let cases = [
        ("2000-01-01T00:00:00Z".to_owned(), json!([])),
        (
            stamp("tx1"),
            json!([{"_id": "drafts.a", "_rev": "tx1", "n": 1}]),
        ),
        (
            stamp("tx2"),
            json!([{"_id": "drafts.a", "_rev": "tx2", "n": 2}]),
        ),
        (stamp("tx3"), json!([{"_id": "a", "_rev": "tx3", "n": 2}])),
    ];
    for (time, expected) in cases {
        assert_eq!(
            stable_doc(&ok(&server, &at(&time)).await),
            expected,
            "{time}"
        );
    }
    let (status, _) = get(&server, &at(&stamp("tx2")), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "drafts never anonymous");
    let (status, body) = get(&server, &format!("{DOCUMENTS}/a?time=yesterday"), true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// `lastRevision=true` returns a deleted document's body right before deletion,
/// a live document's current body, and omits unknown ids; combining it with
/// `revision` or `time`, or passing `lastRevision=false`, returns 400.
#[sqlx::test]
async fn documents_last_revision(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let deleted = ok(&server, &format!("{DOCUMENTS}/drafts.a?lastRevision=true")).await;
    assert_eq!(
        stable_doc(&deleted),
        json!([{"_id": "drafts.a", "_rev": "tx2", "n": 2}])
    );
    let live = ok(&server, &format!("{DOCUMENTS}/a?lastRevision=true")).await;
    assert_eq!(
        stable_doc(&live),
        json!([{"_id": "a", "_rev": "tx3", "n": 2}])
    );
    let unknown = ok(&server, &format!("{DOCUMENTS}/missing?lastRevision=true")).await;
    assert_eq!(unknown, json!({"documents": []}));
    let multi = ok(
        &server,
        &format!("{DOCUMENTS}/drafts.a,a,missing?lastRevision"),
    )
    .await;
    assert_eq!(
        stable_doc(&multi),
        json!([
            {"_id": "drafts.a", "_rev": "tx2", "n": 2},
            {"_id": "a", "_rev": "tx3", "n": 2},
        ])
    );
    for bad in [
        "?lastRevision=false",
        "?lastRevision=true&revision=tx1",
        "?lastRevision=true&time=2020-01-01T00:00:00Z",
    ] {
        let (status, body) = get(&server, &format!("{DOCUMENTS}/a{bad}"), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
}

/// History needs the `history` permission: the administrator has it, an
/// anonymous caller is 401 on every endpoint and never sees a draft. (No
/// signed-in role without it exists yet; its 403 is a unit test.)
#[sqlx::test]
async fn history_needs_history_permission(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let paths = [
        format!("{EVENTS}/drafts.a"),
        format!("{DOCUMENTS}/drafts.a?revision=tx2"),
        "/v2025-02-19/data/history/d1/transactions?excludeContent=true".to_owned(),
        "/v2025-02-19/data/history/d1/transactions/drafts.a?excludeContent=true".to_owned(),
    ];
    for path in &paths {
        assert_eq!(get(&server, path, true).await.0, StatusCode::OK, "{path}");
        let (status, body) = get(&server, path, false).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(!body.contains("\"n\""), "{path}: {body}");
    }
    // Who may ask is settled before what is asked: an anonymous request
    // with bad parameters is 401, not 400 (review W13 F12).
    let bad = [
        format!("{EVENTS}/drafts.a?nextCursor=x"),
        format!("{DOCUMENTS}/drafts.a"),
        "/v2025-02-19/data/history/d1/transactions?limit=x".to_owned(),
    ];
    for path in &bad {
        assert_eq!(
            get(&server, path, true).await.0,
            StatusCode::BAD_REQUEST,
            "{path}"
        );
        assert_eq!(
            get(&server, path, false).await.0,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
}

#[sqlx::test]
async fn history_documents_charges_result_memory_and_rejects_oversized_response(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_core::Limits;

    use crate::data::lake::{server, server_with, store};

    let store = store(pool, &connect, &[]).await;
    let seed = server(store.clone()).await;
    let big = "x".repeat(600);
    let create = format!(r#"[{{"create":{{"_id":"big-doc","_type":"t","pad":"{big}"}}}}]"#);
    super::support::write_log(&seed, &connect, &[("tx-big", &create)]).await;
    drop(seed);

    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.output = 300;
    let limited = server_with(store, |s| s.query_limits(query_limits)).await;

    let (status, body) = get(
        &limited,
        &format!("{DOCUMENTS}/big-doc?revision=tx-big"),
        true,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "oversized history documents response must be rejected by ResultMemory: {body}"
    );
}
