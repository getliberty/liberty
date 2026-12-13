//! Role display and membership visibility for signed-in accounts.

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::super::session::{HOST, OTHER_HOST};
use super::super::harness::{
    ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, BOB_EMAIL, BOB_ID, BOB_PASSWORD, LoginFixture,
};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn users_me_roles_from_membership(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    fx.add_member("p1", ALICE_ID, "contributor").await;
    fx.add_member("p1", BOB_ID, "administrator").await;
    fx.add_member("p2", ALICE_ID, "developer").await;

    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let auth_header = format!("Bearer {token}");

    // Project host p1 reports Alice's exact membership role on p1.
    let me_p1 = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(me_p1.status, StatusCode::OK, "{:?}", me_p1.body);
    let body = me_p1.json();
    assert_eq!(body["id"], ALICE_ID);
    assert_eq!(body["email"], ALICE_EMAIL);
    assert_eq!(body["role"], "contributor");
    assert_eq!(
        body["roles"],
        json!([{"name": "contributor", "title": "Contributor"}])
    );

    // Project host p2 reports Alice's role on p2.
    let me_p2 = fx
        .server
        .request(
            "GET",
            OTHER_HOST,
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(me_p2.status, StatusCode::OK);
    assert_eq!(me_p2.json()["role"], "developer");

    // Global host aggregates roles across Alice's project memberships.
    let me_global = fx
        .server
        .request(
            "GET",
            "localhost",
            "/v2025-02-19/users/me",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(me_global.status, StatusCode::OK);
    let global_body = me_global.json();
    let global_roles: Vec<&str> = global_body["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(global_roles, vec!["contributor", "developer"]);

    // `/projects/p1` lists all project members from `public.memberships`.
    let project = fx
        .server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/projects/p1",
            &[("authorization", &auth_header)],
        )
        .await;
    assert_eq!(project.status, StatusCode::OK);
    let members = project.json()["members"].as_array().unwrap().clone();
    assert_eq!(members.len(), 2, "{members:?}");
    let alice = members.iter().find(|m| m["id"] == ALICE_ID).unwrap();
    assert_eq!(alice["isCurrentUser"], true);
    assert_eq!(alice["role"], "contributor");
    let bob = members.iter().find(|m| m["id"] == BOB_ID).unwrap();
    assert_eq!(bob["isCurrentUser"], false);
    assert_eq!(bob["role"], "administrator");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn projects_endpoint_rejects_anonymous_with_401_and_a_non_member_with_403(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.add_member("p1", ALICE_ID, "viewer").await;

    let anon = fx.server.get(HOST, "/v2025-02-19/projects/p1").await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);

    let token = fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await;
    let auth_header = format!("Bearer {token}");
    let non_member = fx
        .server
        .request(
            "GET",
            OTHER_HOST,
            "/v2025-02-19/projects/p2",
            &[("authorization", &auth_header)],
        )
        .await;
    // Signed in, holding no role in p2: the one membership rule's 403
    // (decision 2026-12-18-session-admission-fix).
    assert_eq!(non_member.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn custom_role_titles_are_bound_to_the_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    let projects = [
        ("p1", HOST, "News desk"),
        ("p2", OTHER_HOST, "Atelier photo"),
    ];
    for (id, _, title) in projects {
        fx.store
            .access()
            .roles()
            .upsert_custom(liberty_store::NewRole {
                project: &id.parse().unwrap(),
                name: "staff",
                title,
                description: "",
                grants_json: "[]",
            })
            .await
            .unwrap();
        fx.add_member(id, ALICE_ID, "staff").await;
    }
    let bearer = format!(
        "Bearer {}",
        fx.login_and_fetch_token(ALICE_EMAIL, ALICE_PASSWORD).await
    );
    let get = async |host: &str, path: &str| {
        let response = fx
            .server
            .request("GET", host, path, &[("authorization", &bearer)])
            .await;
        assert_eq!(response.status, StatusCode::OK);
        response.json()
    };
    let global = get("localhost", "/v2025-02-19/users/me").await;
    assert_eq!(
        global["roles"],
        json!([{"name":"staff","title":projects[0].2}])
    );
    let list = get("localhost", "/v2025-02-19/projects").await;
    for (id, host, title) in projects {
        let me = get(host, "/v2025-02-19/users/me").await;
        let expected = json!([{"name":"staff","title":title}]);
        assert_eq!(me["roles"], expected);
        let one = get(host, &format!("/v2025-02-19/projects/{id}")).await;
        let listed = list
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        for project in [&one, listed] {
            assert_eq!(project["members"][0]["id"], ALICE_ID);
            assert_eq!(project["members"][0]["roles"], expected);
        }
    }
}
