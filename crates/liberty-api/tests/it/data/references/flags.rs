//! Cross-dataset & internal references query flags (`excludeInternalReferences`,
//! `excludePaths`, `limit`) and input validation.

use http::StatusCode;
use liberty_core::AclMode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::seed_dataset;
use crate::grants_read::fixture::GrantEnv;

#[sqlx::test]
async fn cross_dataset_and_internal_references_with_flags(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"target-1","_type":"author","_system":{"group":{"_ref":"target-1"}},"name":"Ada"}"#,
            r#"{"_id":"internal-1","_type":"post","related":{"_type":"reference","_ref":"target-1"}}"#,
        ],
    )
    .await;
    seed_dataset(
        &env,
        "d2",
        AclMode::Public,
        &[
            r#"{
                "_id":"cross-1",
                "_type":"article",
                "refField":{"_type":"crossDatasetReference","_ref":"target-1","_dataset":"d1","_projectId":"p1"},
                "items":[{"_key":"k1","link":{"_type":"crossDatasetReference","_ref":"target-1","_dataset":"d1"}}]
            }"#,
            r#"{
                "_id":"other-project-ref",
                "_type":"article",
                "refField":{"_type":"crossDatasetReference","_ref":"target-1","_dataset":"d1","_projectId":"other-proj"}
            }"#,
        ],
    )
    .await;

    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=true&excludePaths=true&tag=use-referring-documents.external",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "totalCount": 1,
            "references": [{
                "projectId": "p1",
                "datasetName": "d2",
                "documentId": "cross-1"
            }]
        })
    );

    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=true&excludePaths=false",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "totalCount": 1,
            "references": [{
                "projectId": "p1",
                "datasetName": "d2",
                "documentId": "cross-1",
                "paths": ["refField", r#"items[_key=="k1"].link"#]
            }]
        })
    );

    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=false&excludePaths=false",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "totalCount": 2,
            "references": [
                {
                    "projectId": "p1",
                    "datasetName": "d1",
                    "documentId": "internal-1",
                    "paths": ["related"]
                },
                {
                    "projectId": "p1",
                    "datasetName": "d2",
                    "documentId": "cross-1",
                    "paths": ["refField", r#"items[_key=="k1"].link"#]
                }
            ]
        })
    );

    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-1/to?excludeInternalReferences=false&excludePaths=true&limit=1",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalCount"], 2);
    assert_eq!(body["references"].as_array().unwrap().len(), 1);
}

#[sqlx::test]
async fn missing_dataset_and_invalid_inputs(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;

    let (status, _) = env
        .get_json(
            "/v2025-02-19/data/references/no-such-ds/documents/doc1/to",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/-invalid/to",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/doc1/to?bogus=1",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
