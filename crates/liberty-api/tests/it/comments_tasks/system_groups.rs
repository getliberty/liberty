//! Security and query-semantics regression tests for projected `system.group`
//! documents: restricted custom role filtering, `->` dereference enforcement,
//! and ordered/sliced scans (M5-C2 audit).

use std::sync::Arc;

use http::StatusCode;
use liberty_auth::SessionAuthenticator;
use liberty_core::{AuthLimits, ProjectId};
use liberty_store::NewRole;
use liberty_testkit::{builder_with_store, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::mentions::{P1_HOST, SYSTEM_GROUPS_QUERY};
use super::users_global::{create_user, get_json, issue_session};
use crate::data::lake;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn system_groups_restricted_role_deref_and_sliced_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [
        r#"{"_id":"post-1","_type":"post","groupRef":{"_type":"reference","_ref":"_.groups.administrator"}}"#,
    ];
    let store = lake::store(pool, &connect, &docs).await;
    let p1: ProjectId = "p1".parse().unwrap();
    store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &p1,
            name: "posts-only",
            title: "Posts Only",
            description: "",
            grants_json: r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
        })
        .await
        .unwrap();

    let admin_uid = create_user(&store, "u-admin", "Admin", "admin@example.test").await;
    let limited_uid = create_user(&store, "u-limited", "Limited", "limited@example.test").await;
    store
        .access()
        .memberships()
        .upsert(&p1, &admin_uid, "administrator")
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&p1, &limited_uid, "posts-only")
        .await
        .unwrap();
    let admin_token = issue_session(&store, &admin_uid).await;
    let limited_token = issue_session(&store, &limited_uid).await;

    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let srv = spawn_server(
        builder_with_store(store)
            .auth(Arc::new(sessions))
            .build()
            .unwrap(),
    )
    .await;

    // 1. Restricted custom role (`_type == "post"`) gets `[]` on `system.group` scan.
    let (status, restricted_scan) =
        get_json(&srv, P1_HOST, SYSTEM_GROUPS_QUERY, &limited_token).await;
    assert_eq!(status, StatusCode::OK, "{restricted_scan}");
    assert_eq!(restricted_scan["result"], json!([]));

    // 2. Restricted custom role gets `null` on `->` dereference of `_.groups.administrator`.
    let deref_q = "/v2025-02-19/data/query/d1?\
        query=*%5B_id%20%3D%3D%20%22post-1%22%5D%7B_id%2C%22grp%22%3AgroupRef-%3E%7B_id%2C_type%2Cmembers%7D%7D";
    let (status, restricted_deref) = get_json(&srv, P1_HOST, deref_q, &limited_token).await;
    assert_eq!(status, StatusCode::OK, "{restricted_deref}");
    assert_eq!(
        restricted_deref["result"],
        json!([{"_id": "post-1", "grp": null}])
    );

    // 3. Authorized administrator dereferences `_.groups.administrator` cleanly.
    let (status, admin_deref) = get_json(&srv, P1_HOST, deref_q, &admin_token).await;
    assert_eq!(status, StatusCode::OK, "{admin_deref}");
    assert_eq!(
        admin_deref["result"],
        json!([{
            "_id": "post-1",
            "grp": {
                "_id": "_.groups.administrator",
                "_type": "system.group",
                "members": ["u-admin"]
            }
        }])
    );

    // 4. Ordered + sliced `system.group` query returns the exact first two groups.
    let sliced_q = "/v2025-02-19/data/query/d1?\
        query=*%5B_type%20%3D%3D%20%22system.group%22%5D%20%7C%20order(_id%20asc)%5B0...2%5D._id";
    let (status, sliced) = get_json(&srv, P1_HOST, sliced_q, &admin_token).await;
    assert_eq!(status, StatusCode::OK, "{sliced}");
    assert_eq!(
        sliced["result"],
        json!(["_.groups.administrator", "_.groups.contributor"])
    );
}
