//! Document action (`publish`, `unpublish`, `edit`) and `editHistory` (`purge`)
//! write-grant enforcement tests over `/data/actions` and `/data/mutate`.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{ACTIONS_D1, MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

#[sqlx::test]
async fn publish_needs_update_on_published_id(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"doc-1","_type":"post","title":"live"}"#,
            r#"{"_id":"drafts.doc-1","_type":"post","title":"edited"}"#,
        ],
    )
    .await;
    let contributor = env.session_for("u-contrib", "contributor").await;

    // Contributor CAN create and edit drafts (`drafts.**`) and versions (`versions.**`).
    let (status, body) = env
        .post(
            MUTATE_D1,
            Some(&contributor),
            &json!({"mutations":[
                {"create":{"_id":"drafts.doc-2","_type":"post","title":"draft"}},
                {"create":{"_id":"versions.rel1.doc-2","_type":"post","title":"ver"}}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Contributor CANNOT publish `drafts.doc-1` onto existing `doc-1` (needs `update` on `doc-1`).
    let (status, body) = env
        .post(
            ACTIONS_D1,
            Some(&contributor),
            &json!({"actions":[{
                "actionType":"sanity.action.document.publish",
                "draftId":"drafts.doc-1",
                "publishedId":"doc-1"
            }]}),
        )
        .await;
    assert_insufficient_permissions(status, &body);
    assert_eq!(env.doc_raw("d1", "doc-1").await["title"], json!("live"));
    assert_eq!(
        env.doc_raw("d1", "drafts.doc-1").await["title"],
        json!("edited")
    );

    // Contributor CANNOT publish brand-new `drafts.doc-2` onto `doc-2` either.
    let (status, body) = env
        .post(
            ACTIONS_D1,
            Some(&contributor),
            &json!({"actions":[{
                "actionType":"sanity.action.document.publish",
                "draftId":"drafts.doc-2",
                "publishedId":"doc-2"
            }]}),
        )
        .await;
    assert_insufficient_permissions(status, &body);
    assert_eq!(env.doc_raw("d1", "doc-2").await, Value::Null);
}

#[sqlx::test]
async fn viewer_history_read_ok_edit_history_denied(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[r#"{"_id":"doc-1","_type":"post"}"#]).await;
    let viewer = env.session_for("u-view", "viewer").await;
    let editor = env.session_for("u-edit", "editor").await;
    let admin = env.session_for("u-adm", "administrator").await;

    // Viewer CAN read history.
    let (status, _) = env
        .get(
            "/v2025-02-19/data/history/d1/transactions/doc-1?excludeContent=true",
            Some(&viewer),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Viewer and Editor CANNOT delete with `purge: true` (requires `editHistory`).
    let purge_body = json!({"mutations":[{"delete":{"id":"doc-1","purge":true}}]});
    for token in [&viewer, &editor] {
        let (status, body) = env.post(MUTATE_D1, Some(token), &purge_body).await;
        assert_insufficient_permissions(status, &body);
    }
    assert_eq!(env.doc_raw("d1", "doc-1").await["_type"], json!("post"));

    // Administrator (holds `editHistory`) CAN delete with `purge: true`.
    let (status, body) = env.post(MUTATE_D1, Some(&admin), &purge_body).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(env.doc_raw("d1", "doc-1").await, Value::Null);
}

/// Oracle `version-discard`: a purge without `editHistory` on `/data/actions`
/// is 403 `mutationError`, "transaction failed: " and the reason, with the
/// typed item naming the permission and the index of the action.
#[sqlx::test]
async fn a_refused_purge_names_permission_and_action_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let editor = env.session_for("u-edit", "editor").await;
    let reason = "Insufficient permissions; permission \"editHistory\" required";
    let keep = json!({"actionType": "sanity.action.document.version.discard",
        "versionId": "versions.release456.doc0", "purge": false});
    let purge = json!({"actionType": "sanity.action.document.version.discard",
        "versionId": "versions.release456.doc123", "purge": true});
    for (actions, index) in [(json!([purge]), 0), (json!([keep, purge]), 1)] {
        let (status, body) = env
            .post(ACTIONS_D1, Some(&editor), &json!({ "actions": actions }))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body,
            json!({"error": {"description": format!("transaction failed: {reason}"),
                "items": [{"error": {"description": reason, "permission": "editHistory",
                    "type": "insufficientPermissionsError"}, "index": index}],
                "type": "mutationError"}})
        );
    }
}
