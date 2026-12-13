//! Security regression tests for M5-G2b senior audit blockers #1, #2, and #3:
//! - `createIfNotExists?returnDocuments=true` & write-only `returnDocuments`
//! - Cross-tenant copy-from-base actions & variants (`author == $identity`)
//! - Synthetic literal GROQ selection (`[{"_id":"secret-1"}]`)

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{ACTIONS_D1, WriteGrantEnv, assert_insufficient_permissions};

const MUTATE_RETURN_DOCS: &str = "/v2025-02-19/data/mutate/d1?returnIds=true&returnDocuments=true";
const MUTATE_RETURN_DOCS_DRY: &str =
    "/v2025-02-19/data/mutate/d1?returnIds=true&returnDocuments=true&dryRun=true";
const ACTIONS_VARIANT_D1: &str = "/v2025-08-18/data/actions/d1";

#[sqlx::test]
async fn create_if_not_exists_return_documents_never_exfiltrates_ungranted_doc(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[r#"{"_id":"secret-1","_type":"secret","payload":"TOP_SECRET"}"#],
    )
    .await;
    env.create_role(
        "public-creator",
        "Public Creator",
        r#"[{"filter":"_type == \"public\"","permissions":["read","create"]}]"#,
    )
    .await;
    env.create_role(
        "blind-updater",
        "Blind Updater",
        r#"[{"filter":"_type == \"secret\"","permissions":["update"]}]"#,
    )
    .await;
    let public_tok = env.session_for("u-pub", "public-creator").await;
    let blind_tok = env.session_for("u-blind", "blind-updater").await;

    // 1. `createIfNotExists` against an ungranted existing doc must return 403
    //    and never leak its body (both live and dryRun=true).
    let probe = json!({"mutations":[
        {"createIfNotExists":{"_id":"secret-1","_type":"public","title":"bait"}}
    ]});
    for path in [MUTATE_RETURN_DOCS, MUTATE_RETURN_DOCS_DRY] {
        let (status, resp) = env.post(path, Some(&public_tok), &probe).await;
        assert_insufficient_permissions(status, &resp);
        assert!(
            !resp.to_string().contains("TOP_SECRET"),
            "secret body leaked via {path}: {resp}"
        );
    }

    // 2. Write-only caller without `read` using `patch?returnDocuments=true`:
    //    commit succeeds, but unreadable document body is omitted.
    let (status, resp) = env
        .post(
            MUTATE_RETURN_DOCS,
            Some(&blind_tok),
            &json!({"mutations":[{"patch":{"id":"secret-1","set":{"touched":true}}}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(
        !resp.to_string().contains("TOP_SECRET"),
        "write-only caller leaked document body via returnDocuments=true: {resp}"
    );
    assert!(
        resp["results"][0].get("document").is_none(),
        "expected omitted document body: {resp}"
    );
}

#[sqlx::test]
async fn copy_from_base_actions_cannot_exfiltrate_unreadable_source(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"bob-secret","_type":"note","author":"u-bob","secret":"TOP_SECRET"}"#,
            r#"{"_id":"alice-own","_type":"note","author":"u-alice","title":"Mine"}"#,
        ],
    )
    .await;
    env.create_role(
        "tenant-member",
        "Tenant Member",
        r#"[{"filter":"author == $identity","permissions":["read","create","update"]}]"#,
    )
    .await;
    let alice = env.session_for("u-alice", "tenant-member").await;

    // Admin creates a variant definition so variant actions can be attempted.
    let (status, body) = env
        .post(
            ACTIONS_VARIANT_D1,
            Some(&env.admin_token),
            &json!({"actions":[{
                "actionType":"sanity.action.variant.definition.create",
                "variantId":"en",
                "conditions":{"locale":"en"}
            }]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Every copy-from-base action targeting Bob's unreadable doc MUST be rejected.
    let attacks = [
        (
            ACTIONS_D1,
            json!({"actions":[{
                "actionType":"sanity.action.document.edit",
                "publishedId":"bob-secret",
                "draftId":"drafts.bob-secret",
                "patch":{"set":{"author":"u-alice"}}
            }]}),
        ),
        (
            ACTIONS_D1,
            json!({"actions":[{
                "actionType":"sanity.action.document.version.create",
                "publishedId":"bob-secret",
                "versionId":"versions.r1.bob-secret",
                "baseId":"bob-secret"
            }]}),
        ),
        (
            ACTIONS_D1,
            json!({"actions":[{
                "actionType":"sanity.action.document.version.unpublish",
                "publishedId":"bob-secret",
                "versionId":"versions.r1.bob-secret"
            }]}),
        ),
        (
            ACTIONS_VARIANT_D1,
            json!({"actions":[{
                "actionType":"sanity.action.document.variant.create",
                "publishedId":"bob-secret",
                "variantId":"en",
                "bundleId":"drafts",
                "baseId":"bob-secret"
            }]}),
        ),
        (
            ACTIONS_VARIANT_D1,
            json!({"actions":[{
                "actionType":"sanity.action.document.variant.edit",
                "publishedId":"bob-secret",
                "variantId":"en",
                "bundleId":"drafts",
                "patch":{"set":{"author":"u-alice"}}
            }]}),
        ),
    ];
    for (path, attack) in attacks {
        let (status, resp) = env.post(path, Some(&alice), &attack).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "attack={attack} resp={resp}");
        assert!(!resp.to_string().contains("TOP_SECRET"), "{resp}");
    }
    assert_eq!(env.doc_raw("d1", "drafts.bob-secret").await, Value::Null);
    assert_eq!(
        env.doc_raw("d1", "versions.r1.bob-secret").await,
        Value::Null
    );

    // Alice can still edit her own readable document.
    let (status, resp) = env
        .post(
            ACTIONS_D1,
            Some(&alice),
            &json!({"actions":[{
                "actionType":"sanity.action.document.edit",
                "publishedId":"alice-own",
                "draftId":"drafts.alice-own",
                "patch":{"set":{"title":"Edited"}}
            }]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(
        env.doc_raw("d1", "drafts.alice-own").await["title"],
        json!("Edited")
    );
}

#[sqlx::test]
async fn synthetic_literal_groq_selection_cannot_bypass_read_access(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"public-1","_type":"public","title":"ok"}"#,
            r#"{"_id":"secret-1","_type":"secret","secret":"TOP_SECRET"}"#,
        ],
    )
    .await;
    env.create_role(
        "public-only",
        "Public Only",
        r#"[{"filter":"_type == \"public\"","permissions":["read","create","update"]}]"#,
    )
    .await;
    let tok = env.session_for("u-pub", "public-only").await;

    // Synthetic literal query must NOT select, modify, delete, or leak `secret-1`.
    for body in [
        json!({"mutations":[{"delete":{"query":r#"[{"_id":"secret-1"}]"#}}]}),
        json!({"mutations":[{"patch":{"query":r#"[{"_id":"secret-1"}]"#,"set":{"pwned":true}}}]}),
    ] {
        let (status, resp) = env.post(MUTATE_RETURN_DOCS, Some(&tok), &body).await;
        assert_eq!(status, StatusCode::OK, "{resp}");
        assert_eq!(resp["results"], json!([]), "{resp}");
        assert!(!resp.to_string().contains("TOP_SECRET"), "{resp}");
    }
    let stored = env.doc_raw("d1", "secret-1").await;
    assert_eq!(stored["secret"], json!("TOP_SECRET"));
    assert!(stored.get("pwned").is_none(), "{stored}");
}
