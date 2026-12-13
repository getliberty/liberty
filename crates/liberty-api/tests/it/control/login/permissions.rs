//! Access API, via the real server, database and password login flow.

mod aliases;
mod invitations;
mod schemas;

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::session::{BEARER, HOST};
use super::harness::{ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, LoginFixture};

const GRANTS: &str = "/v2025-01-01/users/me/grants";
const PATH: &str = "/v2025-07-11/access/project/p1/user-permissions/me/check";
const MEMBERS: &str =
    "permissions=sanity.project.members.read&permissions=sanity.project.members.invite";

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn checks_only_the_callers_current_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "viewer").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let path = format!("{PATH}?{MEMBERS}&permissions=sanity.organization.read&permissions=unknown");
    for (role, invite) in [
        ("viewer", false),
        ("administrator", true),
        ("editor", false),
    ] {
        fx.add_member("p1", ALICE_ID, role).await;
        let reply = fx.server.request("GET", "localhost", &path, auth).await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
        assert_eq!(
            reply.json(),
            json!({"data":{"sanity.project.members.read":true,
           "sanity.project.members.invite":invite,"sanity.organization.read":false,"unknown":false}})
        );
    }
    for bad in [
        PATH.to_owned(),
        format!("{PATH}?permissions="),
        path.replace("/project/", "/foo/"),
        path.replace("/p1/", "/%2F/"),
    ] {
        assert_eq!(
            fx.server
                .request("GET", "localhost", &bad, auth)
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        fx.server.request("GET", HOST, &path, auth).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.server.get("localhost", &path).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.server
            .request("GET", "localhost", &path, &[BEARER])
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn organization_standing_is_scoped_and_never_derived_from_project_admin(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "administrator").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let org = "/v2025-07-11/access/organization/default/user-permissions/me/check?permissions=sanity.organization.read&permissions=sanity.organization.members.invite&permissions=sanity.project.read";
    let project = format!("{}?{MEMBERS}", PATH.replace("/p1/", "/p2/"));
    let missing = project.replace("/p2/", "/absent/");
    for (role, read, invite) in [
        (None, false, false),
        (Some("administrator"), true, true),
        (Some("member"), true, false),
    ] {
        if let Some(role) = role {
            fx.store
                .access()
                .organization_memberships()
                .upsert(
                    &"default".parse().unwrap(),
                    &ALICE_ID.parse().unwrap(),
                    role,
                )
                .await
                .unwrap();
        }
        let listed = fx
            .server
            .request("GET", "localhost", GRANTS, auth)
            .await
            .json();
        assert_eq!(listed["organizations"].get("default").is_some(), read);
        assert_eq!(listed["projects"].get("p2").is_some(), invite);
        assert!(
            listed["projects"]["p1"]
                .get("sanity.project.datasets")
                .is_some()
        );
        let current = fx.server.request("GET", "localhost", org, auth).await;
        assert_eq!(
            current.json(),
            json!({"data":{
                "sanity.organization.read":read,"sanity.organization.members.invite":invite,"sanity.project.read":false
            }})
        );
        for (resource, visible) in [(&project, invite), (&missing, false)] {
            let other = fx.server.request("GET", "localhost", resource, auth).await;
            assert_eq!(
                other.json(),
                json!({"data":{
                    "sanity.project.members.read":visible,"sanity.project.members.invite":visible
                }})
            );
        }
    }
    let logout = fx
        .server
        .request("POST", HOST, "/v2025-02-19/auth/logout", auth)
        .await;
    assert!(logout.status.is_success());
    for path in [org, GRANTS] {
        assert_eq!(
            fx.server
                .request("GET", "localhost", path, auth)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
}

/// Studio's `RequestPermissionDialog` selects administrator by default unless
/// it finds a user-assignable editor in this unpaged list.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn viewer_can_request_editor_from_own_project_roles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "viewer").await;
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let path = "/v2024-09-26/projects/p1/roles";
    for host in [HOST, "localhost"] {
        let reply = fx.server.request("GET", host, path, auth).await;
        assert_eq!(reply.status, StatusCode::OK);
        let value = reply.json();
        let roles = value.as_array().unwrap();
        assert!(
            roles
                .iter()
                .any(|r| r["name"] == "editor" && r["appliesToUsers"] == true)
        );
        assert_eq!(roles.len(), liberty_auth::builtin_role_names().len());
        for name in liberty_auth::builtin_role_names() {
            let role = roles.iter().find(|r| r["name"] == *name).unwrap();
            assert_eq!(
                role["title"],
                liberty_auth::builtin_definition(name).unwrap().title
            );
            assert_eq!(role["projectId"], "p1");
            assert_eq!(role["isCustom"], false);
        }
    }
    assert_eq!(
        fx.server.get(HOST, path).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.server.request("PUT", HOST, path, auth).await.status,
        StatusCode::NOT_IMPLEMENTED
    );
    let other = path.replace("/p1/", "/p2/");
    assert_eq!(
        fx.server.request("GET", HOST, &other, auth).await.status,
        StatusCode::NOT_FOUND
    );
    // Signed in, but no role in p2: refused as a signed-in caller without
    // access (owner decisions F6).
    assert_eq!(
        fx.server
            .request("GET", "localhost", &other, auth)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

/// The global CLI prompt sees the same current grants as the Access API.
/// Instance standing alone conveys no tenant grants.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn user_grants_follow_membership_without_leaking_other_tenants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "viewer").await;
    fx.store
        .access()
        .instance_admins()
        .grant(liberty_store::PrincipalKind::User, ALICE_ID, "operator")
        .await
        .unwrap();
    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("authorization", bearer.as_str())];
    let fetch = async || fx.server.request("GET", "localhost", GRANTS, auth).await;
    let reply = fetch().await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let read = json!([{"grants":[{"name":"read","params":{}}]}]);
    assert_eq!(
        reply.json(),
        json!({"organizations":{}, "projects":{"p1":{
            "sanity.project": read, "sanity.project.datasets": read,
            "sanity.project.members": read, "sanity.project.roles": read
        }}})
    );
    compare_grants(&fx, auth).await;
    assert!(
        fx.store
            .access()
            .memberships()
            .remove(&"p1".parse().unwrap(), &ALICE_ID.parse().unwrap())
            .await
            .unwrap()
    );
    assert_eq!(
        fetch().await.json(),
        json!({"projects":{}, "organizations":{}})
    );
    assert_eq!(
        fx.server.request("GET", HOST, GRANTS, auth).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.server.get("localhost", GRANTS).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fx.server
            .request("GET", "localhost", GRANTS, &[BEARER])
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

async fn compare_grants(fx: &LoginFixture, auth: &[(&str, &str)]) {
    for role in liberty_manage::ProjectRole::ALL {
        let role = role.name();
        fx.add_member("p1", ALICE_ID, role).await;
        let reply = fx
            .server
            .request("GET", "localhost", GRANTS, auth)
            .await
            .json();
        let checked = fx
            .server
            .request("GET", "localhost", &format!("{PATH}?{MEMBERS}"), auth)
            .await
            .json();
        let grants = reply["projects"]["p1"]["sanity.project.members"][0]["grants"]
            .as_array()
            .unwrap();
        for action in ["read", "invite"] {
            assert_eq!(
                grants.iter().any(|g| g["name"] == action),
                checked["data"][format!("sanity.project.members.{action}")]
                    .as_bool()
                    .unwrap(),
                "{role}"
            );
        }
    }
}
