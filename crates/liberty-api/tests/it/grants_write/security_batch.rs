//! Security regression tests for M5-G2b re-audit findings:
//! - No-op `ifExists: ignore` / `createIfNotExists` must NOT poison `BatchState`
//!   to bypass copy-from-base read checks or follow-up `update` prechecks.
//! - `replaceDraft` (absent draft) and `version.unpublish` (existing version)
//!   must enforce `ReadAccess` on `published` so unreadable published docs
//!   cannot be probed as existence oracles.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{ACTIONS_D1, MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

#[sqlx::test]
async fn noop_create_ignore_never_poisons_batch_state_for_copy_or_update(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"post-1","_type":"post","title":"Original"}"#,
            r#"{"_id":"drafts.bob-secret","_type":"note","author":"u-bob","secret":"TOP_SECRET"}"#,
        ],
    )
    .await;
    let (s, b) = env
        .post(
            ACTIONS_D1,
            Some(&env.admin_token),
            &json!({"actions":[{"actionType":"sanity.action.release.create","releaseId":"r-exist"}]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // Create-only role on `**`, read only on `author == $identity` (no `update`).
    env.create_role(
        "create-all-read-own",
        "Create All Read Own",
        r#"[
            {"filter":"_id in path(\"**\")","permissions":["create"]},
            {"filter":"author == $identity","permissions":["read"]}
        ]"#,
    )
    .await;
    let alice = env.session_for("u-alice", "create-all-read-own").await;

    // Exploit A: `document.create(ifExists: "ignore")` on existing `drafts.bob-secret`
    // followed by `version.create(baseId: "drafts.bob-secret")` MUST NOT bypass read check.
    let (status, resp) = env
        .post(
            ACTIONS_D1,
            Some(&alice),
            &json!({"actions":[
                {
                    "actionType":"sanity.action.document.create",
                    "publishedId":"bob-secret",
                    "ifExists":"ignore",
                    "attributes":{"_id":"drafts.bob-secret","_type":"note","author":"u-alice"}
                },
                {
                    "actionType":"sanity.action.document.version.create",
                    "publishedId":"bob-secret",
                    "versionId":"versions.r1.bob-secret",
                    "baseId":"drafts.bob-secret"
                },
                {
                    "actionType":"sanity.action.document.edit",
                    "publishedId":"bob-secret",
                    "versionId":"versions.r1.bob-secret",
                    "patch":{"set":{"author":"u-alice"}}
                }
            ]}),
        )
        .await;
    assert!(
        matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
        "expected 404 or 403, got {status}: {resp}"
    );
    assert!(!resp.to_string().contains("TOP_SECRET"), "{resp}");
    assert_eq!(
        env.doc_raw("d1", "versions.r1.bob-secret").await,
        Value::Null
    );

    // Exploit B1: `[createIfNotExists("post-1"), patch("post-1", ifRevisionID: "wrong")]`
    // MUST return 403 (never 409 RevisionMismatch).
    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&alice),
            &json!({"mutations":[
                {"createIfNotExists":{"_id":"post-1","_type":"post","title":"bait"}},
                {"patch":{"id":"post-1","ifRevisionID":"wrong-rev","set":{"title":"x"}}}
            ]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);

    // Exploit B2: `[release.import(ifExists: "ignore"), release.edit(ifRevisionID: "wrong")]`
    // MUST return 403 (never 409 RevisionMismatch).
    let (status, resp) = env
        .post(
            ACTIONS_D1,
            Some(&alice),
            &json!({"actions":[
                {
                    "actionType":"sanity.action.release.import",
                    "releaseId":"r-exist",
                    "ifExists":"ignore",
                    "document":{
                        "_id":"_.releases.r-exist",
                        "_type":"system.release",
                        "name":"r-exist",
                        "state":"active",
                        "metadata":{"releaseType":"undecided"}
                    }
                },
                {
                    "actionType":"sanity.action.release.edit",
                    "releaseId":"r-exist",
                    "ifRevisionID":"wrong-rev",
                    "patch":{"set":{"metadata":{"title":"x"}}}
                }
            ]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
}

#[sqlx::test]
async fn replace_draft_and_version_unpublish_close_published_existence_oracle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"bob-pub","_type":"note","author":"u-bob","secret":"TOP_SECRET"}"#,
            r#"{"_id":"versions.r1.bob-pub","_type":"note","author":"u-alice","title":"Mine"}"#,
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

    // 1. `replaceDraft` when draft is absent and `published` is unreadable -> 404.
    let (status, resp) = env
        .post(
            ACTIONS_D1,
            Some(&alice),
            &json!({"actions":[{
                "actionType":"sanity.action.document.replaceDraft",
                "publishedId":"bob-pub",
                "attributes":{"_id":"drafts.bob-pub","_type":"note","author":"u-alice"}
            }]}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{resp}");
    assert_eq!(env.doc_raw("d1", "drafts.bob-pub").await, Value::Null);

    // 2. `version.unpublish` even when `versions.r1.bob-pub` already exists and is
    //    writable by Alice: unreadable `published` MUST still return 404.
    let (status, resp) = env
        .post(
            ACTIONS_D1,
            Some(&alice),
            &json!({"actions":[{
                "actionType":"sanity.action.document.version.unpublish",
                "publishedId":"bob-pub",
                "versionId":"versions.r1.bob-pub"
            }]}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{resp}");
    assert!(
        env.doc_raw("d1", "versions.r1.bob-pub")
            .await
            .get("_system")
            .is_none(),
        "version should not have been marked for unpublish"
    );
}
