//! `/acl`, administrator-only `explain` (SEC-9), and addon dataset grant
//! inheritance tests (M5-G2a).

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, result_ids};
use crate::data::lake;

#[sqlx::test]
async fn acl_returns_role_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    env.create_role(
        "post-editor",
        "Post Editor",
        r#"[{"filter":"_type == \"post\"","permissions":["read","update"]}]"#,
    )
    .await;
    let custom = env.session_for("u-custom", "post-editor").await;
    let contributor = env.session_for("u-contrib", "contributor").await;

    let (status, custom_acl) = env
        .get_json("/v2025-02-19/projects/p1/datasets/d1/acl", Some(&custom))
        .await;
    assert_eq!(status, StatusCode::OK, "{custom_acl}");
    assert_eq!(
        custom_acl,
        json!([{"filter": "_type == \"post\"", "permissions": ["read", "update"]}])
    );

    let (status, contrib_acl) = env
        .get_json(
            "/v2025-02-19/projects/p1/datasets/d1/acl",
            Some(&contributor),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{contrib_acl}");
    assert_eq!(
        contrib_acl,
        json!([
            {"filter": "_id in path(\"**\")", "permissions": ["read", "history"]},
            {"filter": "_id in path(\"drafts.**\") || _id in path(\"versions.**\")", "permissions": ["create", "update"]},
            {"filter": "_type == \"sanity.imageAsset\"", "permissions": ["create"]},
            {"filter": "_type == \"sanity.fileAsset\"", "permissions": ["create"]}
        ])
    );

    // Anonymous gets `[]`.
    let (status, anon_acl) = env
        .get_json("/v2025-02-19/projects/p1/datasets/d1/acl", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(anon_acl, json!([]));
}

#[sqlx::test]
async fn explain_is_administrator_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[r#"{"_id":"a","_type":"post"}"#]).await;
    let editor_token = lake::issue(&env.store, "p1", "editor").await;
    let viewer_token = lake::issue(&env.store, "p1", "viewer").await;
    let contributor = env.session_for("u-contrib", "contributor").await;
    env.create_role(
        "custom-all",
        "Custom All",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read","create","update","history","editHistory"]}]"#,
    )
    .await;
    let custom_all = env.session_for("u-custom-all", "custom-all").await;

    let path = "/v2025-02-19/data/query/d1?query=*&explain=true";

    // Administrator receives SQL plan in `explain`.
    let (status, admin_body) = env.get_json(path, Some(&env.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        admin_body["explain"]
            .as_str()
            .is_some_and(|s| s.contains("SELECT")),
        "{admin_body}"
    );

    // Non-administrators (editor, viewer, contributor, custom role, anonymous) NEVER receive `explain`.
    for (label, token) in [
        ("editor", Some(editor_token.as_str())),
        ("viewer", Some(viewer_token.as_str())),
        ("contributor", Some(contributor.as_str())),
        ("custom-all", Some(custom_all.as_str())),
        ("anonymous", None),
    ] {
        let (status, body) = env.get_json(path, token).await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
        assert!(
            body.get("explain").is_none(),
            "{label} must not receive explain (SEC-9): {body}"
        );
    }
}

#[sqlx::test]
async fn addon_dataset_inherits_parent_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;

    // Create `<ds>-comments` addon dataset via `/comments/d1/setup`.
    let (status, setup) = env
        .post_json(
            "/v2025-02-19/comments/d1/setup",
            Some(&env.admin_token),
            &json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    assert_eq!(setup["datasetName"], json!("d1-comments"));

    // Seed a comment and a task into `d1-comments`.
    let (status, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1-comments?visibility=sync",
            Some(&env.admin_token),
            &json!({"mutations": [
                {"create": {"_id": "comment-1", "_type": "comment", "authorId": "u-restricted"}},
                {"create": {"_id": "comment-2", "_type": "comment", "authorId": "u-other"}},
                {"create": {"_id": "task-1", "_type": "tasks.task", "title": "Internal"}}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // 1. Anonymous cannot read `d1-comments` even though parent `d1` is public.
    let (status, anon_body) = env
        .get_json(
            "/v2025-02-19/data/query/d1-comments?query=*|order(_id)",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result_ids(&anon_body), Vec::<String>::new());

    // 2. Custom role inherits its parent dataset read grants on `d1-comments`.
    env.create_role(
        "own-comments",
        "Own Comments",
        r#"[{"filter":"_type == \"comment\" && authorId == $identity","permissions":["read"]}]"#,
    )
    .await;
    let restricted = env.session_for("u-restricted", "own-comments").await;

    let (status, restricted_body) = env
        .get_json(
            "/v2025-02-19/data/query/d1-comments?query=*|order(_id)&perspective=raw",
            Some(&restricted),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{restricted_body}");
    assert_eq!(result_ids(&restricted_body), ["comment-1"]);

    // 3. `viewer` on `d1-comments` inherits read grants AND gets comment create+update on `/acl`.
    let viewer = env.session_for("u-viewer", "viewer").await;
    let (status, parent_acl) = env
        .get_json("/v2025-02-19/projects/p1/datasets/d1/acl", Some(&viewer))
        .await;
    assert_eq!(status, StatusCode::OK, "{parent_acl}");
    assert_eq!(
        parent_acl,
        json!([{"filter": "_id in path(\"**\")", "permissions": ["read", "history"]}])
    );

    let (status, addon_acl) = env
        .get_json(
            "/v2025-02-19/projects/p1/datasets/d1-comments/acl",
            Some(&viewer),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{addon_acl}");
    assert_eq!(
        addon_acl,
        json!([
            {"filter": "_id in path(\"**\")", "permissions": ["read", "history"]},
            {"filter": "_type == \"comment\"", "permissions": ["create", "update"]}
        ])
    );
}

/// Custom document grants are independent of project-level role discovery.
#[sqlx::test]
async fn role_discovery_keeps_custom_roles_private(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    env.create_role("private", "Private", "[]").await;
    let custom = env.session_for("u-custom", "private").await;
    let reader = env.session_for("u-reader", "contributor").await;
    let path = "/v2024-09-26/projects/p1/roles";
    let (status, body) = env.get_json(path, Some(&custom)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = env.get_json(path, Some(&reader)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.as_array().unwrap().len(),
        liberty_auth::builtin_role_names().len()
    );
    for row in body.as_array().unwrap() {
        assert_ne!(row["name"], "private");
        assert!(row.get("grants").is_none());
    }
}

#[derive(Default, Debug)]
struct Acquisitions(std::sync::atomic::AtomicUsize);

impl liberty_store::PoolObserver for Acquisitions {
    fn on_acquire(&self, _: &'static str, _: std::time::Duration) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn on_timeout(&self, _: &'static str) {}
}

#[sqlx::test]
async fn editor_acl_needs_only_dataset_resolution(pool: PgPoolOptions, connect: PgConnectOptions) {
    use liberty_auth::TokenAuthenticator;
    use liberty_core::AuthLimits;
    use std::sync::{Arc, atomic::Ordering};

    let calls = Arc::new(Acquisitions::default());
    let store = lake::store(pool, &connect, &[])
        .await
        .with_pool_observer(calls.clone());
    let token = lake::issue(&store, "p1", "editor").await;
    let now = std::time::Instant::now();
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT)
        .with_clock(move || now);
    let server = lake::server_with(store, |state| state.auth(Arc::new(auth))).await;
    let header = format!("Bearer {token}");
    let acl = || async {
        let response = server
            .request(
                "GET",
                lake::HOST,
                "/v2025-02-19/projects/p1/datasets/d1/acl",
                &[("authorization", &header)],
            )
            .await;
        assert_eq!(response.status, StatusCode::OK);
        response.json()
    };
    let cold = acl().await;
    calls.0.store(0, Ordering::Relaxed);
    assert_eq!(acl().await, cold);
    assert_eq!(
        calls.0.load(Ordering::Relaxed),
        1,
        "warm token, profile-independent grants"
    );
}
