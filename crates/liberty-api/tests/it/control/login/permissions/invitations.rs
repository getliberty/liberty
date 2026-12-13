//! `POST`/`GET /invitations/project/<p>` as the Sanity CLI's `users invite`
//! and `users list --invitations` send them: on the global host only, run
//! through the catalog's `invite.*` commands. Hosted status codes are
//! unverified (research `mgmt-invite-answer`). Human review: auth, tenant.

use http::StatusCode;
use liberty_auth::token_sha256;
use liberty_core::AuthLimits;
use liberty_store::{NewRobot, RobotResourceKind};
use liberty_testkit::TestResponse as Response;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture};
use crate::control::session::{HOST, PROJECT};

const GLOBAL: &str = "localhost";
const PATH: &str = "/v2025-09-22/invitations/project/p1";

/// Alice, signed in with `role` at `p1`, and her bearer header value.
async fn alice(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    role: &str,
) -> (LoginFixture, String) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member(PROJECT, ALICE_ID, role).await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    (fx, format!("Bearer {token}"))
}

async fn invite(fx: &LoginFixture, bearer: &str, host: &str, path: &str, body: Value) -> Response {
    let headers = [
        ("authorization", bearer),
        ("content-type", "application/json"),
    ];
    fx.server
        .send("POST", host, path, &headers, &body.to_string())
        .await
}

async fn list(fx: &LoginFixture, bearer: &str) -> Response {
    fx.server
        .request("GET", GLOBAL, PATH, &[("authorization", bearer)])
        .await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_create_201_and_list_in_the_cli_shape(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (fx, bearer) = alice(pool, connect, "administrator").await;
    let body = json!({"email": "ann@example.test", "role": "viewer"});
    let created = invite(&fx, &bearer, GLOBAL, PATH, body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let mut created = created.json();
    let code = created.as_object_mut().unwrap().remove("code").unwrap();
    assert!(code.as_str().is_some_and(|code| !code.is_empty()));
    let created_at = created["createdAt"].as_str().unwrap().to_owned();
    assert!(created_at.ends_with('Z'), "{created_at}");
    let expected = json!({
        "email": "ann@example.test", "createdAt": created_at, "isAccepted": false,
        "isRevoked": false, "acceptedByUserId": null,
        "roles": [{"name": "viewer", "title": "Viewer"}],
    });
    assert_eq!(created, expected);
    let listed = list(&fx, &bearer).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    assert_eq!(listed.json(), json!([expected]));
    // `GET /projects/<p>` counts it (`pendingInvites`).
    let auth = [("authorization", bearer.as_str())];
    let project = fx
        .server
        .request("GET", HOST, "/v2025-09-22/projects/p1", &auth)
        .await;
    assert_eq!(
        project.json()["pendingInvites"],
        json!(1),
        "{:?}",
        project.body
    );
    // The CLI sends it to the global host only.
    let body = json!({"email": "bob@example.test", "role": "viewer"});
    let on_project_host = invite(&fx, &bearer, HOST, PATH, body).await;
    assert_eq!(on_project_host.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_duplicate_pending_address_is_409(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (fx, bearer) = alice(pool, connect, "administrator").await;
    let first = json!({"email": "ann@example.test", "role": "viewer"});
    assert_eq!(
        invite(&fx, &bearer, GLOBAL, PATH, first).await.status,
        StatusCode::CREATED
    );
    let again = json!({"email": "ANN@example.test", "role": "editor"});
    let duplicate = invite(&fx, &bearer, GLOBAL, PATH, again).await;
    assert_eq!(
        duplicate.status,
        StatusCode::CONFLICT,
        "{:?}",
        duplicate.body
    );
    let answer = duplicate.json();
    assert_eq!(answer["statusCode"], json!(409));
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|message| message.contains("pending invitation")),
        "{answer}"
    );
    assert_eq!(list(&fx, &bearer).await.json().as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_unknown_role_is_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (fx, bearer) = alice(pool, connect, "administrator").await;
    let body = json!({"email": "ann@example.test", "role": "translator"});
    let unknown = invite(&fx, &bearer, GLOBAL, PATH, body).await;
    assert_eq!(
        unknown.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        unknown.body
    );
    assert_eq!(list(&fx, &bearer).await.json(), json!([]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_need_the_invite_grant_and_hide_foreign_projects(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (fx, bearer) = alice(pool, connect, "viewer").await;
    let body = || json!({"email": "ann@example.test", "role": "viewer"});
    let denied = invite(&fx, &bearer, GLOBAL, PATH, body()).await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND, "{:?}", denied.body);
    // A viewer may read the project's members, so the (empty) list.
    assert_eq!(list(&fx, &bearer).await.json(), json!([]));
    let foreign = "/v2025-09-22/invitations/project/p2";
    let other = invite(&fx, &bearer, GLOBAL, foreign, body()).await;
    let missing = "/v2025-09-22/invitations/project/missing";
    let absent = invite(&fx, &bearer, GLOBAL, missing, body()).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert_eq!((absent.status, absent.json()), (other.status, other.json()));
    assert_eq!(denied.json(), other.json(), "a refusal reveals no tenant");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_never_assign_a_role_above_the_inviters(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (fx, bearer) = alice(pool, connect, "viewer").await;
    // An organization administrator holds `invite` on every project of the
    // organization, but no project role's grants: every role is above it.
    fx.store
        .access()
        .organization_memberships()
        .upsert(
            &"default".parse().unwrap(),
            &ALICE_ID.parse().unwrap(),
            "administrator",
        )
        .await
        .unwrap();
    for role in ["administrator", "developer"] {
        let body = json!({"email": "ann@example.test", "role": role});
        let above = invite(&fx, &bearer, GLOBAL, PATH, body).await;
        assert_eq!(
            above.status,
            StatusCode::NOT_FOUND,
            "{role}: {:?}",
            above.body
        );
    }
    assert_eq!(list(&fx, &bearer).await.json(), json!([]));
    // Her viewer membership holds every grant the viewer role holds.
    let body = json!({"email": "ann@example.test", "role": "viewer"});
    let within = invite(&fx, &bearer, GLOBAL, PATH, body).await;
    assert_eq!(within.status, StatusCode::CREATED, "{:?}", within.body);
}

/// A robot token with `role` at `p1`, as `Bearer` header value.
async fn robot(fx: &LoginFixture, id: &str, role: &str) -> String {
    let token = format!("sk-robot-{id}-0123456789abcdef0123456789abcdef");
    let robot = id.parse().unwrap();
    let access = fx.store.access();
    access
        .robots()
        .create(NewRobot {
            id: &robot,
            label: id,
            token_sha256: &token_sha256(&token),
            created_by: "test",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Project,
            managed_by_id: PROJECT,
        })
        .await
        .unwrap();
    access
        .robot_memberships()
        .upsert(&robot, RobotResourceKind::Project, PROJECT, &[role])
        .await
        .unwrap();
    format!("Bearer {token}")
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn invitations_by_robots_obey_the_robot_ceiling(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (fx, _) = alice(pool, connect, "viewer").await;
    // A developer robot acts as an editor, which may not invite.
    let developer = robot(&fx, "r-dev", "developer").await;
    let body = || json!({"email": "ann@example.test", "role": "viewer"});
    let capped = invite(&fx, &developer, GLOBAL, PATH, body()).await;
    assert_eq!(capped.status, StatusCode::NOT_FOUND, "{:?}", capped.body);
    // An administrator robot keeps its role and may hand it out.
    let admin = robot(&fx, "r-admin", "administrator").await;
    let body = json!({"email": "ann@example.test", "role": "administrator"});
    let created = invite(&fx, &admin, GLOBAL, PATH, body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(
        list(&fx, &developer).await.json().as_array().unwrap().len(),
        1
    );
}
