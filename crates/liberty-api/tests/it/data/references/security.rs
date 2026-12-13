//! Per-dataset ACL and custom-role grant isolation tests for incoming references.

use http::StatusCode;
use liberty_core::AclMode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::seed_dataset;
use crate::grants_read::fixture::GrantEnv;

#[sqlx::test]
async fn security_private_sibling_and_custom_role_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"target-a","_type":"public","title":"A"}"#,
            r#"{"_id":"drafts.target-a","_type":"public","title":"Draft A"}"#,
            r#"{"_id":"pub-ref-to-priv","_type":"public","ref":{"_type":"crossDatasetReference","_ref":"secret-doc","_dataset":"priv-a","_projectId":"p1"}}"#,
        ],
    )
    .await;
    seed_dataset(
        &env,
        "priv-a",
        AclMode::Private,
        &[r#"{"_id":"secret-doc","_type":"secret","title":"Hidden"}"#],
    )
    .await;
    seed_dataset(
        &env,
        "priv-b",
        AclMode::Private,
        &[
            r#"{"_id":"priv-ref-public-type","_type":"public","ref":{"_type":"crossDatasetReference","_ref":"target-a","_dataset":"d1","_projectId":"p1"}}"#,
            r#"{"_id":"priv-ref-secret-type","_type":"secret","ref":{"_type":"crossDatasetReference","_ref":"target-a","_dataset":"d1","_projectId":"p1"}}"#,
        ],
    )
    .await;

    // Anonymous on public d1 MUST NOT see references from private sibling priv-b.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-a/to?excludeInternalReferences=true&excludePaths=true",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"totalCount": 0, "references": []}));

    // Anonymous on private target priv-a MUST NOT see references even from public d1.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/priv-a/documents/secret-doc/to?excludeInternalReferences=true&excludePaths=true",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"totalCount": 0, "references": []}));

    // Stranger (signed-in, no project role) on private target priv-a gets zero info leak.
    let stranger = env.stranger_session("u-stranger").await;
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/priv-a/documents/secret-doc/to?excludeInternalReferences=true&excludePaths=true",
            Some(&stranger),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"totalCount": 0, "references": []}));

    // Custom role allowed ONLY on d1 sees zero references from priv-b.
    env.create_role(
        "d1-only",
        "D1 Only",
        r#"[{"filter":"sanity::dataset() == \"d1\"","permissions":["read"]}]"#,
    )
    .await;
    let d1_only_tok = env.session_for("u-d1", "d1-only").await;
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-a/to?excludeInternalReferences=true&excludePaths=true",
            Some(&d1_only_tok),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"totalCount": 0, "references": []}));

    // Custom role allowed on `_type == "public"` sees ONLY the public-type doc in priv-b.
    env.create_role(
        "public-types",
        "Public Types",
        r#"[{"filter":"_type == \"public\"","permissions":["read"]}]"#,
    )
    .await;
    let public_tok = env.session_for("u-pub", "public-types").await;
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-a/to?excludeInternalReferences=true&excludePaths=true",
            Some(&public_tok),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "totalCount": 1,
            "references": [{
                "projectId": "p1",
                "datasetName": "priv-b",
                "documentId": "priv-ref-public-type"
            }]
        })
    );

    // Admin sees both references from priv-b.
    let (status, body) = env
        .get_json(
            "/v2025-02-19/data/references/d1/documents/target-a/to?excludeInternalReferences=true&excludePaths=true",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalCount"], 2);
}
