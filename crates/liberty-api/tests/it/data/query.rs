//! `/data/query`: GET and POST, parameters, perspective, errors. Most
//! queries here read no documents; the store's own reading (`PgSource`) is
//! tested in `liberty-store` and the conformance stages.
//!
//! Beside these, in `query/`:
//! - `cache_headers`: edge-safe CDN caching headers on `GET|POST /data/query`;
//! - `outsiders`: callers who may read nothing never reach the project's
//!   compiled queries;
//! - `overload`: when the database or the slots say no;
//! - `parse_errors`: hosted GROQ parse-error texts and positions;
//! - `project_path`: through the global host's project path;
//! - `pushdown`: what it pushes to the store (`explain`);
//! - `slow_readers`: results taken too slowly;
//! - `source_maps`: `resultSourceMap` (`true` and `withKeyArraySelector`);
//! - `sync_tags`: the `syncTags` of an answer, by API version.

mod cache_headers;
mod outsiders;
pub(super) mod overload;
mod parse_errors;
mod project_path;
mod pushdown;
mod slow_readers;
mod source_maps;
mod sync_tags;

use http::StatusCode;
use liberty_core::{Limits, RequestLimits};
use serde_json::json;
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{ADMIN, HOST, server, server_with, store};

pub(super) const JSON: (&str, &str) = ("content-type", "application/json");

/// The response body without its timing.
pub(super) fn without_ms(mut body: serde_json::Value) -> serde_json::Value {
    assert!(body["ms"].is_u64(), "{body}");
    body.as_object_mut().unwrap().remove("ms");
    body
}

#[sqlx::test]
async fn query_get_and_post_return_same_body(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let get = server
        .get(
            HOST,
            "/v2025-02-19/data/query/d1?query=%7B%22n%22%3A%20%24n%2C%20%22s%22%3A%20%24s%7D&%24n=1&%24s=%22%C3%A9%22",
        )
        .await;
    let post = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/query/d1",
            &[JSON],
            r#"{"query": "{\"n\": $n, \"s\": $s}", "params": {"n": 1, "s": "é"}}"#,
        )
        .await;
    assert_eq!(get.status, StatusCode::OK);
    assert_eq!(post.status, StatusCode::OK);
    let (get, tags) = sync_tags::without_tags(without_ms(get.json()));
    assert_eq!(get, sync_tags::without_tags(without_ms(post.json())).0);
    assert_eq!(tags.len(), 1, "one dataset-wide tag from v2021-03-25");
    assert_eq!(
        get,
        json!({"query": "{\"n\": $n, \"s\": $s}", "result": {"n": 1, "s": "é"}})
    );
}

#[sqlx::test]
async fn query_return_query_false_omits_query(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let response = server
        .get(HOST, "/v1/data/query/d1?query=1%2B2&returnQuery=false")
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(without_ms(response.json()), json!({"result": 3}));
    // Keys come in Sanity's order.
    let text = std::str::from_utf8(&response.body).unwrap();
    assert!(text.starts_with(r#"{"ms":"#), "{text}");
    assert!(text.ends_with(r#","result":3}"#), "{text}");
}

#[sqlx::test]
async fn query_params_must_be_json(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let response = server
        .get(HOST, "/v1/data/query/d1?query=%24beer&%24beer=Headroom")
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(response.json());
}

#[sqlx::test]
async fn query_parse_error_offsets_are_utf16(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    // `"é😀" + ]`: `]` is at byte 11, UTF-16 offset 8.
    let response = server
        .send(
            "POST",
            HOST,
            "/v1/data/query/d1",
            &[JSON],
            r#"{"query": "\"é😀\" + ]"}"#,
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let body = response.json();
    assert_eq!(
        (&body["error"]["start"], &body["error"]["end"]),
        (&json!(8), &json!(9))
    );
    insta::assert_json_snapshot!(body);
}

#[sqlx::test]
async fn query_default_perspective_depends_on_api_version(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Before v2025-02-19 the default is `raw` (drafts too); from it,
    // `published`.
    let docs = [
        r#"{"_id":"a","_type":"t"}"#,
        r#"{"_id":"drafts.a","_type":"t"}"#,
        r#"{"_id":"drafts.b","_type":"t"}"#,
    ];
    let server = server(store(pool, &connect, &docs).await).await;
    let ids = |version: &'static str| {
        let server = &server;
        async move {
            let path = format!(
                "/{version}/data/query/d1?query=*%5B_type%3D%3D%22t%22%5D%20%7C%20order(_id)._id"
            );
            let response = server.request("GET", HOST, &path, &[ADMIN]).await;
            assert_eq!(response.status, StatusCode::OK, "{version}");
            response.json()["result"].clone()
        }
    };
    let raw = json!(["a", "drafts.a", "drafts.b"]);
    assert_eq!(ids("v1").await, raw);
    assert_eq!(ids("v2025-02-18").await, raw);
    assert_eq!(ids("v2025-02-19").await, json!(["a"]));
    assert_eq!(ids("vX").await, json!(["a"]));
}

#[sqlx::test]
async fn query_store_failure_is_500_not_empty(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = [r#"{"_id":"a","_type":"t"}"#];
    let server = server(store(pool, &connect, &docs).await).await;
    // The database loses the documents table under the running server.
    let mut admin = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("ALTER TABLE documents RENAME TO documents_gone")
        .execute(&mut admin)
        .await
        .unwrap();
    let response = server
        .request("GET", HOST, "/v2025-02-19/data/query/d1?query=*", &[ADMIN])
        .await;
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.json(),
        json!({"statusCode": 500, "error": "Internal Server Error", "message": "Internal Server Error"})
    );
}

#[sqlx::test]
async fn query_stack_rejected_before_2025_02_19(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = |version: &str| format!("/{version}/data/query/d1?query=1&perspective=rA%2Cdrafts");
    let old = server.get(HOST, &path("v2025-02-18")).await;
    assert_eq!(old.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(old.json());
    let new = server.get(HOST, &path("v2025-02-19")).await;
    assert_eq!(new.status, StatusCode::OK);
}

#[sqlx::test]
async fn query_post_rejects_unknown_body_key(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let send = |body: &'static str| server.send("POST", HOST, "/v1/data/query/d1", &[JSON], body);
    let unknown = send(r#"{"query": "1", "perspective": "raw"}"#).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown.json()["error"]["type"], json!("httpBadRequest"));
    let invalid = send(r#"{"query": "#).await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!("query_post_invalid_json", invalid.json());
}

#[sqlx::test]
async fn query_body_over_the_limit_is_truncated(pool: PgPoolOptions, connect: PgConnectOptions) {
    // The query endpoint has its own limit, above the default one.
    let server = server_with(store(pool, &connect, &[]).await, |state| {
        state.request_limits(RequestLimits {
            max_body_bytes: 100,
            query_body_bytes: 1000,
            ..Limits::DEFAULT.request
        })
    })
    .await;
    let body = |digits: usize| format!(r#"{{"query": "1{}"}}"#, "0".repeat(digits));
    let path = "/v1/data/query/d1";
    let under = server.send("POST", HOST, path, &[JSON], &body(500)).await;
    assert_eq!(
        under.status,
        StatusCode::OK,
        "over the default, under the query limit"
    );
    let over = server.send("POST", HOST, path, &[JSON], &body(1000)).await;
    assert_eq!(over.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(over.json());
}

#[sqlx::test]
async fn query_unknown_dataset_is_boom_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let response = server.get(HOST, "/v1/data/query/nope?query=1").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    insta::assert_json_snapshot!(response.json());
}

#[sqlx::test]
async fn query_explain_only_returns_null_result(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/v1/data/query/d1?query=1&explain=only";
    let admin = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(admin.status, StatusCode::OK);
    let body = without_ms(admin.json());
    assert_eq!(body["result"], json!(null));
    assert!(body["explain"].is_string(), "{body}");
    // The plan is for authenticated callers only.
    let anonymous = server.get(HOST, path).await;
    assert_eq!(
        without_ms(anonymous.json()),
        json!({"query": "1", "result": null})
    );
    // On the wire: the envelope around a `null` placeholder, byte for byte,
    // with its exact length.
    let raw = std::str::from_utf8(&anonymous.body).unwrap();
    let (ms, rest) = raw
        .strip_prefix(r#"{"ms":"#)
        .and_then(|raw| raw.split_once(','))
        .unwrap_or_else(|| panic!("{raw}"));
    assert!(ms.bytes().all(|b| b.is_ascii_digit()), "{raw}");
    assert_eq!(rest, r#""query":"1","result":null}"#);
    let length = &anonymous.headers[http::header::CONTENT_LENGTH];
    assert_eq!(length.to_str().unwrap(), raw.len().to_string());
}

/// An authenticated `explain` names each scan's SQL: its source was asked
/// to record what it ran.
#[sqlx::test]
async fn query_explain_names_the_scan_sql(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/v1/data/query/d1?query=*&explain=true";
    let admin = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(admin.status, StatusCode::OK);
    let explain = admin.json()["explain"].clone();
    let explain = explain.as_str().expect("explain is text");
    assert!(
        explain.contains("SELECT") && explain.contains("-- coverage: "),
        "{explain}"
    );
}

#[sqlx::test]
async fn query_bad_token_is_401_before_anything_else(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let response = server
        .request(
            "GET",
            HOST,
            "/v1/data/query/nope?query=*[",
            &[("authorization", "Bearer wrong")],
        )
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}
