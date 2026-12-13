//! `/data/history/{ds}/transactions`: the NDJSON stream as Studio reads it
//! (S/core/store/translog/getTransactionsLogs.ts, getJsonStream.ts).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{LIFE, get, lake, lines, stable};
use crate::data::lake::{ADMIN, HOST};

const BASE: &str = "/v2025-02-19/data/history/d1/transactions";

/// What Studio's timeline asks (getDocumentTransactions.ts).
const STUDIO: &str = "tag=sanity.studio.documents.history&excludeContent=true&limit=50\
                      &includeIdentifiedDocumentsOnly=true&effectFormat=mendoza";

#[sqlx::test]
async fn transactions_ndjson_shape_and_content_type(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let path = format!("{BASE}/a,drafts.a?{STUDIO}&fromTransaction=");
    let response = server.request("GET", HOST, &path, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.headers["content-type"], "application/x-ndjson");
    let body = String::from_utf8(response.body.to_vec()).unwrap();
    let lines = lines(&body);
    let ids: Vec<_> = lines.iter().map(|line| line["id"].clone()).collect();
    assert_eq!(ids, [json!("tx1"), json!("tx2"), json!("tx3")]);
    assert_eq!(
        stable(lines[2].clone()),
        json!({
            "id": "tx3", "timestamp": "<timestamp>", "author": "admin",
            "documentIDs": ["a", "drafts.a"],
            "effects": {
                "a": lines[2]["effects"]["a"].clone(),
                "drafts.a": lines[2]["effects"]["drafts.a"].clone(),
            },
            "mutations": [
                {"delete": {"id": "drafts.a"}},
                {"createOrReplace": lines[2]["mutations"][1]["createOrReplace"].clone()},
            ],
        })
    );
}

/// `fromTransaction` is a transaction or revision id, inclusive; Studio
/// drops it itself.
#[sqlx::test]
async fn from_and_to_transaction_are_inclusive(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let path = format!("{BASE}/drafts.a?{STUDIO}&fromTransaction=tx2&toTransaction=tx3");
    let (status, body) = get(&server, &path, true).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<_> = lines(&body).iter().map(|line| line["id"].clone()).collect();
    assert_eq!(ids, [json!("tx2"), json!("tx3")]);
    let reverse = format!("{BASE}?excludeContent=true&reverse=true&limit=2");
    let (_, body) = get(&server, &reverse, true).await;
    let ids: Vec<_> = lines(&body).iter().map(|line| line["id"].clone()).collect();
    assert_eq!(ids, [json!("tx4"), json!("tx3")]);
    let unknown = format!("{BASE}/a?excludeContent=true&fromTransaction=nope");
    assert_eq!(
        get(&server, &unknown, true).await.0,
        StatusCode::BAD_REQUEST
    );
}

/// Studio's release activity reads newest first up to a transaction.
#[sqlx::test]
async fn reverse_up_to_a_transaction(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let path = format!("{BASE}?excludeContent=true&reverse=true&toTransaction=tx3");
    let (status, body) = get(&server, &path, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<_> = lines(&body).iter().map(|line| line["id"].clone()).collect();
    assert_eq!(ids, [json!("tx3"), json!("tx2"), json!("tx1")]);
}

#[sqlx::test]
async fn transactions_without_exclude_content_is_403(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    for query in ["", "?excludeContent=false"] {
        let (status, body) = get(&server, &format!("{BASE}/a{query}"), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{query}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        // The hosted answer (fixture `history-reads`).
        assert_eq!(body["error"]["type"], "permissionDeniedError");
        assert_eq!(
            body["error"]["description"],
            "This API requires excludeContent to be true"
        );
    }
}

/// `excludeMutations` defaults to false (OQ-12).
#[sqlx::test]
async fn exclude_mutations_omits_mutations(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let path = format!("{BASE}/drafts.a?excludeContent=true&excludeMutations=true");
    let (_, body) = get(&server, &path, true).await;
    let lines = lines(&body);
    assert_eq!(lines.len(), 3);
    assert!(
        lines.iter().all(|line| line.get("mutations").is_none()),
        "{body}"
    );
}

/// Effects are mendoza pairs Studio applies: a delete is `[0,null]`
/// (`isDeletePatch`), a create's revert likewise.
#[sqlx::test]
async fn effect_format_mendoza(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let path = format!("{BASE}/a,drafts.a?{STUDIO}");
    let (_, body) = get(&server, &path, true).await;
    let lines = lines(&body);
    assert_eq!(lines[0]["effects"]["drafts.a"]["revert"], json!([0, null]));
    assert_eq!(lines[2]["effects"]["drafts.a"]["apply"], json!([0, null]));
    let other = format!("{BASE}/a?excludeContent=true&effectFormat=json");
    assert_eq!(get(&server, &other, true).await.0, StatusCode::BAD_REQUEST);
}

/// A failure after the 200 ends the stream with an error line, never a
/// silently short stream.
#[sqlx::test]
async fn stream_error_becomes_error_line(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, db) = lake(pool, &connect, LIFE).await;
    sqlx::query("UPDATE txn_log SET effects = '{}' WHERE txn_id = 'tx2'")
        .execute(&db)
        .await
        .unwrap();
    let (status, body) = get(&server, &format!("{BASE}/drafts.a?{STUDIO}"), true).await;
    assert_eq!(status, StatusCode::OK);
    let lines = lines(&body);
    assert_eq!(lines.len(), 2, "{body}");
    assert_eq!(lines[0]["id"], "tx1");
    assert_eq!(
        lines[1],
        json!({"error": {"description": "Internal Server Error"}})
    );
}

#[sqlx::test]
async fn unauthenticated_is_401_unauthenticated_error_line(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, _db) = lake(pool, &connect, LIFE).await;
    let (status, body) = get(&server, &format!("{BASE}/a?{STUDIO}"), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"]["type"], "unauthenticatedError");
    assert!(
        body.get("errorCode").is_none(),
        "Studio adds SIO-401-ANF itself"
    );
}
