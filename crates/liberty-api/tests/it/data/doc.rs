//! `/data/doc`: ids, parameters, omissions and access.

use http::StatusCode;
use liberty_core::{Limits, RequestLimits};
use serde_json::json;
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lake::{ADMIN, HOST, server, server_with, store};

const DOCS: &[&str] = &[
    r#"{"_id":"a","_type":"t","title":"A"}"#,
    r#"{"_id":"b-c","_type":"t"}"#,
    r#"{"_id":"drafts.a","_type":"t","title":"A draft"}"#,
];

/// `(ids of documents, omitted)` of a doc response.
fn summary(body: &serde_json::Value) -> (Vec<String>, serde_json::Value) {
    let ids = body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["_id"].as_str().unwrap().to_owned())
        .collect();
    (ids, body["omitted"].clone())
}

#[sqlx::test]
async fn doc_returns_stored_bodies_and_omissions(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server
        .request("GET", HOST, "/v1/data/doc/d1/a,x,drafts.a", &[ADMIN])
        .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert!(body["ms"].is_u64());
    assert_eq!(body["documents"][0]["title"], json!("A"));
    assert_eq!(
        summary(&body),
        (
            vec!["a".to_owned(), "drafts.a".to_owned()],
            json!([{"id": "x", "reason": "existence"}])
        )
    );
}

#[sqlx::test]
async fn doc_splits_raw_commas_and_decodes_percent_2c(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, DOCS).await).await;
    // `b%2Dc` is one encoded id (`b-c`); the raw comma separates.
    let response = server.get(HOST, "/v1/data/doc/d1/b%2Dc,a").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        summary(&response.json()).0,
        ["b-c".to_owned(), "a".to_owned()]
    );
    // `%2C` is a comma inside one id, not a separator. Ids "aren't
    // validated beyond UTF-8" (D:doc): one no document can have is
    // simply not there.
    let encoded = server
        .request("GET", HOST, "/v1/data/doc/d1/a%2Cb,a", &[ADMIN])
        .await;
    assert_eq!(encoded.status, StatusCode::OK, "{:?}", encoded.body);
    assert_eq!(
        summary(&encoded.json()),
        (
            vec!["a".to_owned()],
            json!([{"id": "a,b", "reason": "existence"}])
        )
    );
}

/// Any UTF-8 id is looked up (D:doc), including ids outside the id syntax
/// documents can have; only invalid UTF-8 is a 400.
#[sqlx::test]
async fn doc_ids_are_not_validated_beyond_utf8(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server
        .request(
            "GET",
            HOST,
            "/v1/data/doc/d1/-x,a..b,%C3%A9%20,,a,-x?excludeContent=true",
            &[ADMIN],
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    // An allowed caller: request order, repeats collapsed, `existence`.
    assert_eq!(
        response.json()["omitted"],
        json!([
            {"id": "-x", "reason": "existence"},
            {"id": "a..b", "reason": "existence"},
            {"id": "é ", "reason": "existence"},
            {"id": "", "reason": "existence"}
        ])
    );
    // Only invalid UTF-8 is refused, with the reference's message.
    let invalid = server.get(HOST, "/v1/data/doc/d1/a,%FF").await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    let description = invalid.json()["error"]["description"].clone();
    assert!(
        description
            .as_str()
            .is_some_and(|text| text.starts_with("invalid UTF-8 in ID")),
        "{description}"
    );
}

/// Ids outside the id syntax get their reason from the caller's access
/// like every other id: an anonymous caller on a private dataset reads
/// nothing, so every id is `permission`, in request order.
#[sqlx::test]
async fn doc_unnamable_ids_follow_access(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, DOCS).await;
    let mut admin = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("UPDATE datasets SET acl_mode = 'private' WHERE name = 'd1'")
        .execute(&mut admin)
        .await
        .unwrap();
    let server = server(store).await;
    let path = "/v1/data/doc/d1/a%2Cb,a,a..b";
    let anonymous = server.get(HOST, path).await;
    assert_eq!(anonymous.status, StatusCode::OK, "{:?}", anonymous.body);
    assert_eq!(
        summary(&anonymous.json()),
        (
            vec![],
            json!([
                {"id": "a,b", "reason": "permission"},
                {"id": "a", "reason": "permission"},
                {"id": "a..b", "reason": "permission"}
            ])
        )
    );
    let allowed = server.request("GET", HOST, path, &[ADMIN]).await;
    assert_eq!(
        summary(&allowed.json()),
        (
            vec!["a".to_owned()],
            json!([
                {"id": "a,b", "reason": "existence"},
                {"id": "a..b", "reason": "existence"}
            ])
        )
    );
}

#[sqlx::test]
async fn doc_anonymous_callers_get_permission_omissions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server.get(HOST, "/v1/data/doc/d1/a,drafts.a").await;
    assert_eq!(
        summary(&response.json()),
        (
            vec!["a".to_owned()],
            json!([{"id": "drafts.a", "reason": "permission"}])
        )
    );
}

#[sqlx::test]
async fn doc_unknown_parameter_lists_names(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server
        .get(
            HOST,
            "/v2025-02-19/data/doc/d1/a?perspective=raw&tag=t&foo=1",
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(response.json());
}

#[sqlx::test]
async fn doc_exclude_content_requires_value(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let bare = server.get(HOST, "/v1/data/doc/d1/a?excludeContent").await;
    assert_eq!(bare.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!("doc_exclude_content_bare", bare.json());
    let excluded = server
        .get(HOST, "/v1/data/doc/d1/a,x?excludeContent=true")
        .await;
    assert_eq!(excluded.status, StatusCode::OK);
    let body = excluded.json();
    assert_eq!(body["documents"], json!(null));
    assert_eq!(body["omitted"], json!([{"id": "x", "reason": "existence"}]));
}

#[sqlx::test]
async fn doc_include_all_versions_gated_by_api_version(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let old = server
        .request(
            "GET",
            HOST,
            "/v2025-02-18/data/doc/d1/a?includeAllVersions",
            &[ADMIN],
        )
        .await;
    assert_eq!(old.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(old.json());
    let new = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/doc/d1/a?includeAllVersions",
            &[ADMIN],
        )
        .await;
    assert_eq!(new.status, StatusCode::OK);
    assert_eq!(
        summary(&new.json()).0,
        ["a".to_owned(), "drafts.a".to_owned()]
    );
}

#[sqlx::test]
async fn doc_id_count_is_capped(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server_with(store(pool, &connect, DOCS).await, |state| {
        state.request_limits(RequestLimits {
            max_doc_ids: 2,
            ..Limits::DEFAULT.request
        })
    })
    .await;
    assert_eq!(
        server.get(HOST, "/v1/data/doc/d1/a,b-c").await.status,
        StatusCode::OK
    );
    let response = server.get(HOST, "/v1/data/doc/d1/a,b-c,x").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(response.json());
}

#[sqlx::test]
async fn doc_repeated_tag_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server.get(HOST, "/v1/data/doc/d1/a?tag=x&tag=y").await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    insta::assert_json_snapshot!(response.json());
}

#[sqlx::test]
async fn doc_unknown_dataset_is_boom_404(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, DOCS).await).await;
    let response = server.get(HOST, "/v1/data/doc/nope/a").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(
        response.json(),
        // The hosted body (oracle `missing-dataset`).
        json!({"statusCode": 404, "error": "Dataset not found",
            "message": "Dataset \"nope\" not found for project ID \"p1\""})
    );
}

/// Security audit 2026-12-05 `sec/doc-response-unbudgeted`: a doc response
/// is written within a query's result memory share, like a query result,
/// so many large doc responses cannot hold memory no budget counts.
#[sqlx::test]
async fn a_doc_response_past_its_result_share_is_400(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.output = 400;
    let server = server_with(store(pool, &connect, DOCS).await, |state| {
        state.query_limits(query_limits)
    })
    .await;
    let small = server
        .request("GET", HOST, "/v1/data/doc/d1/b-c", &[ADMIN])
        .await;
    assert_eq!(small.status, StatusCode::OK);
    let response = server
        .request("GET", HOST, "/v1/data/doc/d1/a,b-c,drafts.a", &[ADMIN])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["type"], "validationError");
}
