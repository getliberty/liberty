//! Resource bounds for `GET /data/references/{dataset}/documents/{id}/to` (H5):
//! per-document extracted path cap and `ResultMemory` / `CatalogReply` accounting.

use http::StatusCode;
use liberty_core::Limits;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST, server_with, store};
use crate::grants_read::fixture::GrantEnv;

#[sqlx::test]
async fn incoming_references_caps_extracted_paths_per_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let refs: Vec<Value> = (0..150)
        .map(|i| json!({"_key": format!("k{i}"), "_type": "reference", "_ref": "target-1"}))
        .collect();
    let big_doc = json!({
        "_id": "many-refs",
        "_type": "post",
        "items": refs,
    })
    .to_string();
    let env = GrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"target-1","_type":"author","name":"Ada"}"#,
            &big_doc,
        ],
    )
    .await;

    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=false&excludePaths=false",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalCount"], 1);
    let paths = body["references"][0]["paths"].as_array().unwrap();
    assert_eq!(
        paths.len(),
        64,
        "extracted paths per document must be capped at 64, got {}",
        paths.len()
    );
}

#[sqlx::test]
async fn incoming_references_charges_result_memory_and_rejects_oversized_response(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs: Vec<String> = std::iter::once(r#"{"_id":"target-1","_type":"author"}"#.to_owned())
        .chain((0..8).map(|i| {
            format!(
                r#"{{"_id":"ref-doc-with-long-name-{i}","_type":"post","related":{{"_type":"reference","_ref":"target-1"}}}}"#
            )
        }))
        .collect();
    let doc_refs: Vec<&str> = docs.iter().map(String::as_str).collect();
    let store = store(pool, &connect, &doc_refs).await;

    let mut query_limits = Limits::DEFAULT.query;
    query_limits.memory.output = 250;
    let server = server_with(store, |state| state.query_limits(query_limits)).await;

    let resp = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=false&excludePaths=false",
            &[ADMIN],
        )
        .await;
    assert_eq!(
        resp.status,
        StatusCode::BAD_REQUEST,
        "oversized incoming-references response must be rejected by ResultMemory: {:?}",
        resp.body
    );
}
