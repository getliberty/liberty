//! Control-plane & special write guards: `system.group` read-only projection
//! enforcement, addon comments dataset write grants, and role-based dataset
//! creation (M5 Task G2b; Review Focus #5; audit row 36).

mod robot_grants;

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};

#[sqlx::test]
async fn system_group_documents_are_not_client_writable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let admin = env.session_for("u-adm", "administrator").await;

    // Even an administrator cannot create, replace, patch, or delete
    // `_.groups.*` in ANY document variant (published, draft, release version).
    for body in [
        json!({"mutations":[{"create":{"_id":"_.groups.editor","_type":"system.group","members":[]}}]}),
        json!({"mutations":[{"create":{"_id":"drafts._.groups.administrator","_type":"system.group","members":[]}}]}),
        json!({"mutations":[{"create":{"_id":"versions.r1._.groups.administrator","_type":"system.group","members":[]}}]}),
        json!({"mutations":[{"create":{"_id":"drafts._.groups.","_type":"system.group","members":[]}}]}),
        json!({"mutations":[{"createOrReplace":{"_id":"_.groups.custom","_type":"system.group"}}]}),
        json!({"mutations":[{"patch":{"id":"_.groups.administrator","set":{"title":"pwn"}}}]}),
        json!({"mutations":[{"patch":{"id":"drafts._.groups.administrator","set":{"title":"pwn"}}}]}),
        json!({"mutations":[{"delete":{"id":"_.groups.viewer"}}]}),
    ] {
        let (status, resp) = env.post(MUTATE_D1, Some(&admin), &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
        assert!(
            resp.to_string().contains("system.group"),
            "expected system.group refusal, got {resp}"
        );
    }
    assert_eq!(env.doc_raw("d1", "_.groups.custom").await, Value::Null);
    assert_eq!(
        env.doc_raw("d1", "drafts._.groups.administrator").await,
        Value::Null
    );
    assert_eq!(
        env.doc_raw("d1", "versions.r1._.groups.administrator")
            .await,
        Value::Null
    );
}

#[sqlx::test]
async fn addon_comments_write_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let admin = env.session_for("u-adm", "administrator").await;
    let viewer = env.session_for("u-view", "viewer").await;

    // Set up `d1-comments` addon dataset.
    let (status, setup) = env
        .post("/v2025-02-19/comments/d1/setup", Some(&admin), &json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    assert_eq!(setup["datasetName"], json!("d1-comments"));

    let comments_mutate = "/v2025-02-19/data/mutate/d1-comments?returnIds=true";

    // Viewer CAN create and update `_type == "comment"` on `d1-comments`.
    let (status, body) = env
        .post(
            comments_mutate,
            Some(&viewer),
            &json!({"mutations":[{"create":{"_id":"c1","_type":"comment","text":"hello"}}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.doc_raw("d1-comments", "c1").await["text"],
        json!("hello")
    );

    let (status, body) = env
        .post(
            comments_mutate,
            Some(&viewer),
            &json!({"mutations":[{"patch":{"id":"c1","set":{"text":"updated"}}}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.doc_raw("d1-comments", "c1").await["text"],
        json!("updated")
    );

    // Viewer CANNOT create non-comment docs on `d1-comments`, nor write comments on parent `d1`.
    let (status, resp) = env
        .post(
            comments_mutate,
            Some(&viewer),
            &json!({"mutations":[{"create":{"_id":"t1","_type":"tasks.task"}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(env.doc_raw("d1-comments", "t1").await, Value::Null);

    let (status, resp) = env
        .post(
            MUTATE_D1,
            Some(&viewer),
            &json!({"mutations":[{"create":{"_id":"c2","_type":"comment"}}]}),
        )
        .await;
    assert_insufficient_permissions(status, &resp);
    assert_eq!(env.doc_raw("d1", "c2").await, Value::Null);
}

#[sqlx::test]
async fn dataset_management_requires_direct_infrastructure_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "super-doc-role",
        "Super Doc Role",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read","create","update","history","editHistory"]}]"#,
    )
    .await;

    let viewer = env.session_for("u-view", "viewer").await;
    let contributor = env.session_for("u-contrib", "contributor").await;
    let editor = env.session_for("u-edit", "editor").await;
    let developer = env.session_for("u-dev", "developer").await;
    let custom = env.session_for("u-custom", "super-doc-role").await;
    let admin = env.session_for("u-adm", "administrator").await;

    // Anonymous -> 401.
    let (status, body) = env
        .send_json("PUT", "/v2025-02-19/datasets/d-anon", None, &json!({}))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Full document grants alone confer no project rights.
    for (label, tok) in [
        ("viewer", &viewer),
        ("contributor", &contributor),
        ("editor", &editor),
        ("super-doc-role", &custom),
    ] {
        let (status, body) = env
            .send_json(
                "PUT",
                "/v2025-02-19/datasets/d-denied",
                Some(tok),
                &json!({"aclMode":"private"}),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
    }

    for (name, token) in [("d-admin", &admin), ("d-dev", &developer)] {
        let path = format!("/v2025-02-19/datasets/{name}");
        let (status, body) = env
            .send_json("PUT", &path, Some(token), &json!({"aclMode":"private"}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["datasetName"], name);
        assert_eq!(body["aclMode"], "private");
        let (status, body) = env
            .send_json("DELETE", &path, Some(token), &json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["deleted"], true);
    }
}
