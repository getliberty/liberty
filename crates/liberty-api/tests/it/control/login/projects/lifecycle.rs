//! HTTP lifecycle tests for `/v{v}/organizations`, `/v{v}/organizations/{id}`,
//! and `PATCH|DELETE /v{v}/projects/{project}`.

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{callers, cli_body, create};
use crate::control::login::harness::{ALICE_ID, LoginFixture};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn http_organizations_and_projects_lifecycle(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let (alice, bob) = callers(&fx).await;
    let alice_json = [
        ("authorization", alice.as_str()),
        ("content-type", "application/json"),
    ];
    let bob_json = [
        ("authorization", bob.as_str()),
        ("content-type", "application/json"),
    ];

    let denied = fx
        .server
        .send(
            "POST",
            "localhost",
            "/v2025-05-14/organizations",
            &alice_json,
            r#"{"name":"Blocked"}"#,
        )
        .await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND, "{:?}", denied.body);

    fx.store
        .access()
        .instance_admins()
        .grant(liberty_store::PrincipalKind::User, ALICE_ID, "bootstrap")
        .await
        .unwrap();
    let created_org = fx
        .server
        .send(
            "POST",
            "localhost",
            "/v2025-05-14/organizations",
            &alice_json,
            r#"{"name":"North","slug":"north-org"}"#,
        )
        .await;
    assert_eq!(
        created_org.status,
        StatusCode::CREATED,
        "{:?}",
        created_org.body
    );
    let org_id = created_org.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(created_org.json()["createdByUserId"], ALICE_ID);

    let org_path = format!("/v2025-05-14/organizations/{org_id}");
    let fetched = fx
        .server
        .request(
            "GET",
            "localhost",
            &org_path,
            &[("authorization", alice.as_str())],
        )
        .await;
    assert_eq!(fetched.status, StatusCode::OK, "{:?}", fetched.body);
    assert_eq!(fetched.json()["slug"], "north-org");

    let patched_org = fx
        .server
        .send(
            "PATCH",
            "localhost",
            &org_path,
            &alice_json,
            r#"{"name":"North Updated","slug":null}"#,
        )
        .await;
    assert_eq!(patched_org.status, StatusCode::OK, "{:?}", patched_org.body);
    assert_eq!(
        patched_org.json(),
        json!({"id": org_id, "name": "North Updated", "slug": null})
    );

    let foreign_org = fx
        .server
        .request(
            "GET",
            "localhost",
            &org_path,
            &[("authorization", bob.as_str())],
        )
        .await;
    assert_eq!(foreign_org.status, StatusCode::NOT_FOUND);

    let proj = create(&fx, "localhost", &alice, &cli_body(&org_id)).await;
    assert_eq!(proj.status, StatusCode::CREATED, "{:?}", proj.body);
    let proj_id = proj.json()["id"].as_str().unwrap().to_owned();
    let proj_path = format!("/v2025-05-14/projects/{proj_id}");

    let foreign_patch = fx
        .server
        .send(
            "PATCH",
            "localhost",
            &proj_path,
            &bob_json,
            r#"{"displayName":"Hijacked"}"#,
        )
        .await;
    assert_eq!(foreign_patch.status, StatusCode::NOT_FOUND);

    let patched_proj = fx
        .server
        .send(
            "PATCH",
            "localhost",
            &proj_path,
            &alice_json,
            r#"{"displayName":"Renamed Blog"}"#,
        )
        .await;
    assert_eq!(
        patched_proj.status,
        StatusCode::OK,
        "{:?}",
        patched_proj.body
    );
    assert_eq!(
        patched_proj.json(),
        json!({"id": proj_id, "organizationId": org_id, "displayName": "Renamed Blog"})
    );

    let blocked_org_del = fx
        .server
        .request(
            "DELETE",
            "localhost",
            &org_path,
            &[("authorization", alice.as_str())],
        )
        .await;
    assert_eq!(blocked_org_del.status, StatusCode::CONFLICT);

    let deleted_proj = fx
        .server
        .request(
            "DELETE",
            "localhost",
            &proj_path,
            &[("authorization", alice.as_str())],
        )
        .await;
    assert_eq!(
        deleted_proj.status,
        StatusCode::OK,
        "{:?}",
        deleted_proj.body
    );
    assert_eq!(deleted_proj.json(), json!({"deleted": true}));

    let deleted_org = fx
        .server
        .request(
            "DELETE",
            "localhost",
            &org_path,
            &[("authorization", alice.as_str())],
        )
        .await;
    assert_eq!(deleted_org.status, StatusCode::OK, "{:?}", deleted_org.body);
    assert_eq!(deleted_org.json(), json!({"deleted": true}));

    let default_del = fx
        .server
        .request(
            "DELETE",
            "localhost",
            "/v2025-05-14/organizations/default",
            &[("authorization", alice.as_str())],
        )
        .await;
    assert_eq!(default_del.status, StatusCode::CONFLICT);
}
