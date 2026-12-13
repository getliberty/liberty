//! `sanity projects create` over HTTP: `GET /organizations`, then
//! `POST /projects` (`v2025-05-14`, global host), then the first dataset on
//! the new project's own host with the same session. Only an organization
//! administrator creates; the creator administers the project at once.

mod lifecycle;

use http::StatusCode;
use liberty_core::{AuthLimits, UserId};
use liberty_store::DEFAULT_ORGANIZATION;
use liberty_testkit::TestResponse;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::LoginFixture;
use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, BOB_EMAIL, BOB_ID, BOB_PASSWORD};
use crate::control::session::PROJECT;

/// The CLI's create path (`services/projects.ts`).
const CREATE: &str = "/v2025-05-14/projects";

/// Alice administers the default organization (and views `p1`); Bob
/// administers `p1` only.
pub(super) async fn callers(fx: &LoginFixture) -> (String, String) {
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    let alice: UserId = ALICE_ID.parse().unwrap();
    fx.store
        .access()
        .organization_memberships()
        .upsert(&DEFAULT_ORGANIZATION, &alice, "administrator")
        .await
        .unwrap();
    // Password login runs on a project host, which needs a membership there.
    fx.add_member(PROJECT, ALICE_ID, "viewer").await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    fx.add_member(PROJECT, BOB_ID, "administrator").await;
    let alice = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bob = fx.login_and_fetch_token(BOB_EMAIL, BOB_PASSWORD).await;
    (format!("Bearer {alice}"), format!("Bearer {bob}"))
}

pub(super) async fn create(
    fx: &LoginFixture,
    host: &str,
    bearer: &str,
    body: &serde_json::Value,
) -> TestResponse {
    let headers = [
        ("authorization", bearer),
        ("content-type", "application/json"),
    ];
    fx.server
        .send("POST", host, CREATE, &headers, &body.to_string())
        .await
}

pub(super) fn cli_body(organization: &str) -> serde_json::Value {
    json!({"displayName": "Blog", "organizationId": organization,
           "metadata": {"integration": "cli"}})
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn cli_projects_create_shapes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let (alice, _) = callers(&fx).await;
    let auth = [("authorization", alice.as_str())];

    let organizations = fx
        .server
        .request("GET", "localhost", "/v2025-05-14/organizations", &auth)
        .await;
    assert_eq!(
        organizations.status,
        StatusCode::OK,
        "{:?}",
        organizations.body
    );
    let listed = organizations.json();
    assert_eq!(listed[0]["id"], "default", "{listed}");
    assert!(listed[0].get("slug").is_some(), "{listed}");

    let created = create(&fx, "localhost", &alice, &cli_body("default")).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let mut body = created.json();
    let id = body["id"].as_str().unwrap().to_owned();
    assert!(
        id.len() == 8
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "{id}"
    );
    let at = body["createdAt"].as_str().unwrap().to_owned();
    assert!(at.ends_with('Z'), "{at}");
    for field in ["id", "createdAt", "updatedAt"] {
        body[field].take();
    }
    for field in ["createdAt", "updatedAt"] {
        body["members"][0][field].take();
    }
    assert_eq!(
        body,
        json!({"id": null, "displayName": "Blog", "organizationId": "default", "metadata": {},
               "createdAt": null, "updatedAt": null,
               "members": [{"id": ALICE_ID, "createdAt": null, "updatedAt": null,
                            "isCurrentUser": true, "isRobot": false, "role": "administrator",
                            "roles": [{"name": "administrator", "title": "Administrator"}]}]})
    );

    // The CLI then creates the first dataset on the new project's host, with
    // the same session: the membership holds from the create's commit.
    let host = format!("{id}.localhost");
    let headers = [
        ("authorization", alice.as_str()),
        ("content-type", "application/json"),
    ];
    let dataset = fx
        .server
        .send(
            "PUT",
            &host,
            "/v2025-09-16/datasets/production",
            &headers,
            r#"{"aclMode":"public"}"#,
        )
        .await;
    assert_eq!(dataset.status, StatusCode::CREATED, "{:?}", dataset.body);
    let datasets = fx
        .server
        .request("GET", &host, "/v2025-09-16/datasets", &auth)
        .await;
    assert_eq!(datasets.status, StatusCode::OK, "{:?}", datasets.body);
    assert_eq!(datasets.json()[0]["name"], "production");
    let projects = fx
        .server
        .request("GET", "localhost", "/v2025-09-22/projects", &auth)
        .await;
    let ids: Vec<_> = projects
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].clone())
        .collect();
    assert!(ids.contains(&json!(id)), "the creator lists it: {ids:?}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn only_organization_administrators_create_projects(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = sqlx::PgPool::connect_with(connect.clone()).await.unwrap();
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    let (alice, bob) = callers(&fx).await;
    // A project administrator, a foreign or missing organization: no such
    // place, as every management refusal.
    for (bearer, organization) in [(&bob, "default"), (&alice, "nowhere")] {
        let refused = create(&fx, "localhost", bearer, &cli_body(organization)).await;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{:?}", refused.body);
    }
    let anonymous = fx
        .server
        .send(
            "POST",
            "localhost",
            CREATE,
            &[("content-type", "application/json")],
            &cli_body("default").to_string(),
        )
        .await;
    assert_eq!(
        anonymous.status,
        StatusCode::UNAUTHORIZED,
        "{:?}",
        anonymous.body
    );
    // The project host does not serve creation.
    let on_project = create(&fx, "p1.localhost", &alice, &cli_body("default")).await;
    assert_eq!(
        on_project.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        on_project.body
    );
    // Refused, never ignored: no organization, a caller-chosen id, a blank name.
    for body in [
        json!({"displayName": "Blog"}),
        json!({"displayName": "Blog", "organizationId": "default", "id": "mine1"}),
        json!({"displayName": "  ", "organizationId": "default"}),
    ] {
        let refused = create(&fx, "localhost", &alice, &body).await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{body}: {:?}",
            refused.body
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(count, 2, "only p1 and p2");
}
