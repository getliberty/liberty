//! The CLI's requests and the answers it reads: `201` with the created
//! origin (numeric id), the list, `200 {id, deleted: true}`, the documented
//! `409` and `400`s, and who may call them where.

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ORIGINS, add, caller, created_id, listed};
use crate::control::login::harness::LoginFixture;
use crate::control::session::HOST;

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cli_cors_add_list_delete_shapes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let bearer = caller(&fx, "administrator").await;
    assert_eq!(listed(&fx, &bearer).await, json!([]));

    let created = add(&fx, &bearer, "https://Studio.Example:443/", true).await;
    let id = created_id(&created);
    let mut body = created.json();
    let created_at = body["createdAt"].take();
    assert!(
        created_at.as_str().is_some_and(|at| at.ends_with('Z')),
        "{created_at:?}"
    );
    assert_eq!(
        body,
        json!({"id": id, "origin": "https://studio.example", "allowCredentials": true,
               "projectId": "p1", "createdAt": null, "updatedAt": null, "deletedAt": null}),
        "normalised as the CLI normalises it"
    );
    body["createdAt"] = created_at;
    assert_eq!(listed(&fx, &bearer).await, json!([body]));

    let again = add(&fx, &bearer, "https://studio.example", false).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
    let message = again.json()["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        message.contains("Duplicate origin already exists for this project"),
        "{message}"
    );
    for (origin, credentials) in [
        ("*", true),
        ("https://a.example/path", false),
        ("example.com", false),
        ("file:///tmp", false),
    ] {
        let refused = add(&fx, &bearer, origin, credentials).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{origin}");
    }
    // A blanket wildcard without credentials is allowed; ids only grow.
    assert!(created_id(&add(&fx, &bearer, "*", false).await) > id);

    let auth = [("authorization", bearer.as_str())];
    let path = format!("{ORIGINS}/{id}");
    let deleted = fx.server.request("DELETE", "localhost", &path, &auth).await;
    assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.body);
    assert_eq!(deleted.json(), json!({"id": id, "deleted": true}));
    let gone = fx.server.request("DELETE", "localhost", &path, &auth).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    let bad = format!("{ORIGINS}/abc");
    let refused = fx.server.request("DELETE", "localhost", &bad, &auth).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let left = listed(&fx, &bearer).await;
    assert_eq!(left.as_array().map(Vec::len), Some(1));
    assert_eq!(left[0]["origin"], "*");
    assert_eq!(left[0]["allowCredentials"], false);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cors_routes_need_the_grant_the_global_host_and_the_callers_own_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let bearer = caller(&fx, "viewer").await;
    let auth = [("authorization", bearer.as_str())];
    // A refusal reveals no more than an absent project (management HTTP).
    let denied = add(&fx, &bearer, "https://studio.example", true).await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND);
    let foreign = ORIGINS.replace("/p1/", "/p2/");
    for (method, path) in [
        ("GET", foreign.as_str()),
        ("DELETE", "/v2025-08-14/projects/p2/cors/1"),
    ] {
        let reply = fx.server.request(method, "localhost", path, &auth).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let on_project_host = fx.server.request("GET", HOST, ORIGINS, &auth).await;
    assert_eq!(on_project_host.status, StatusCode::NOT_FOUND);
    let anonymous = fx.server.request("GET", "localhost", ORIGINS, &[]).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM cors_origins")
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(count, 0, "nothing was added");
}
