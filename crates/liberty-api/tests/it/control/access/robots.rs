//! Robots (API tokens) over the Access API, as `sanity tokens
//! add|list|delete|rotate` call them, over the real token table and the
//! data plane `liberty serve` runs: the shapes the CLI reads, a deleted
//! or rotated token refused on its very next request on this node, and
//! foreign, missing and malformed targets. Human review: auth.

use std::sync::Arc;

use http::StatusCode;
use liberty_auth::TokenAuthenticator;
use liberty_core::{AclMode, AuthLimits, DatasetScope, Limits};
use liberty_store::Store;
use liberty_testkit::{TestResponse, TestServer, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{GLOBAL_HOST, HOST, dataset_in, issue, store};

const ROBOTS: &str = "/v2025-07-11/access/project/p1/robots";
const QUERY: &str = "/v2025-02-19/data/query/d1?query=count(*)";

/// A server whose data plane and management plane read the token table.
async fn server(store: Store) -> TestServer {
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let state = builder_with_store(store)
        .auth(Arc::new(auth))
        .management(&Limits::DEFAULT)
        .unwrap()
        .build()
        .unwrap();
    spawn_server(state).await
}

async fn call(
    server: &TestServer,
    method: &str,
    path: &str,
    token: &str,
    body: &str,
) -> TestResponse {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    server.send(method, GLOBAL_HOST, path, &headers, body).await
}

/// The body `tokens add` posts for a project token holding `role`.
fn add_body(label: &str, project: &str, role: &str) -> String {
    json!({"label": label,
           "memberships": [{"resourceId": project, "resourceType": "project", "roleNames": [role]}]})
    .to_string()
}

/// The status of a data-plane query with `token` on `p1`'s host.
async fn query(server: &TestServer, token: &str) -> StatusCode {
    let bearer = format!("Bearer {token}");
    server
        .request("GET", HOST, QUERY, &[("authorization", bearer.as_str())])
        .await
        .status
}

#[sqlx::test]
async fn cli_tokens_add_list_use_delete(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store).await;

    let path = format!("{ROBOTS}?sendNotification=false&tag=sanity.cli");
    let created = call(
        &server,
        "POST",
        &path,
        &admin,
        &add_body("ci", "p1", "viewer"),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let mut robot = created.json();
    let token = robot["token"].take();
    let token = token.as_str().unwrap().to_owned();
    let id = robot["id"].as_str().unwrap().to_owned();
    let created_at = robot["createdAt"].take();
    assert!(created_at.as_str().is_some_and(|at| at.ends_with('Z')));
    let project = json!({"resourceType": "project", "resourceId": "p1"});
    assert_eq!(
        robot,
        json!({"id": id, "label": "ci", "createdAt": null, "expiresAt": null,
               "memberships": [{"resourceType": "project", "resourceId": "p1",
                                "roleNames": ["viewer"], "lastSeenAt": null}],
               "managedBy": project, "token": null})
    );
    robot["createdAt"] = created_at;
    robot.as_object_mut().unwrap().remove("token");

    let listed = call(&server, "GET", ROBOTS, &admin, "").await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let data = listed.json()["data"].clone();
    assert_eq!(listed.json()["nextCursor"], Value::Null);
    let ours: Vec<&Value> = data
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["id"] == id)
        .collect();
    assert_eq!(ours, [&robot], "listed without its token");
    assert!(!listed.json().to_string().contains(&token));

    assert_eq!(query(&server, &token).await, StatusCode::OK);
    let gone = call(&server, "DELETE", &format!("{ROBOTS}/{id}"), &admin, "").await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{:?}", gone.body);
    // Cached by the query above; refused at once, not after the TTL.
    assert_eq!(query(&server, &token).await, StatusCode::UNAUTHORIZED);
    let again = call(&server, "DELETE", &format!("{ROBOTS}/{id}"), &admin, "").await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "the CLI's 'not found'");
}

#[sqlx::test]
async fn a_robot_rotates_its_own_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store).await;
    let created = call(
        &server,
        "POST",
        ROBOTS,
        &admin,
        &add_body("ci", "p1", "editor"),
    )
    .await;
    let old = created.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(query(&server, &old).await, StatusCode::OK);

    let rotate = "/v2025-07-11/access/robots/me/rotate";
    let rotated = call(&server, "POST", rotate, &old, "").await;
    assert_eq!(rotated.status, StatusCode::OK, "{:?}", rotated.body);
    let body = rotated.json();
    assert_eq!(body["id"], created.json()["id"]);
    assert_eq!(body["memberships"][0]["roleNames"], json!(["editor"]));
    let new = body["token"].as_str().unwrap();
    assert_ne!(new, old);
    assert_eq!(
        query(&server, &old).await,
        StatusCode::UNAUTHORIZED,
        "the old one at once"
    );
    assert_eq!(query(&server, new).await, StatusCode::OK);
    assert_eq!(
        call(&server, "POST", rotate, &old, "").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn foreign_missing_and_malformed_targets(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let p2 = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    dataset_in(&store, &p2, AclMode::Private).await;
    let admin = issue(&store, "p1", "administrator").await;
    let viewer = issue(&store, "p1", "viewer").await;
    let server = server(store).await;
    let theirs = call(
        &server,
        "POST",
        "/v2025-07-11/access/project/p2/robots",
        &admin,
        &add_body("x", "p2", "viewer"),
    )
    .await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND, "{:?}", theirs.body);

    for path in [
        "/v2025-07-11/access/project/p2/robots",
        "/v2025-07-11/access/project/nope/robots",
        "/v2025-07-11/access/organization/acme/robots",
        "/v2025-07-11/access/project/p1/robots/missing",
    ] {
        let method = if path.ends_with("missing") {
            "DELETE"
        } else {
            "GET"
        };
        let answer = call(&server, method, path, &admin, "").await;
        assert_eq!(
            answer.status,
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            answer.body
        );
    }
    assert_eq!(
        call(&server, "GET", ROBOTS, &viewer, "").await.status,
        StatusCode::NOT_FOUND
    );
    for (path, body) in [
        (ROBOTS.to_owned(), add_body("x", "p2", "viewer")),
        (ROBOTS.to_owned(), add_body("x", "p1", "developer")),
        (ROBOTS.to_owned(), add_body(" ", "p1", "viewer")),
        (format!("{ROBOTS}?limit=0"), String::new()),
        (format!("{ROBOTS}?bogus=1"), String::new()),
    ] {
        let method = if body.is_empty() { "GET" } else { "POST" };
        let answer = call(&server, method, &path, &admin, &body).await;
        assert_eq!(
            answer.status,
            StatusCode::BAD_REQUEST,
            "{path} {body}: {:?}",
            answer.body
        );
    }
}

#[sqlx::test]
async fn pages_and_roles_read_as_the_cli_reads_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store).await;
    for label in ["a", "b"] {
        call(
            &server,
            "POST",
            ROBOTS,
            &admin,
            &add_body(label, "p1", "viewer"),
        )
        .await;
    }
    let mut seen = Vec::new();
    let mut path = format!("{ROBOTS}?limit=1");
    loop {
        let page = call(&server, "GET", &path, &admin, "").await.json();
        seen.extend(
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].clone()),
        );
        let Some(cursor) = page["nextCursor"].as_str() else {
            break;
        };
        path = format!("{ROBOTS}?limit=1&nextCursor={cursor}");
    }
    assert_eq!(
        seen.len(),
        3,
        "the admin token and both new ones, once each: {seen:?}"
    );

    let roles = call(
        &server,
        "GET",
        "/v2025-07-11/access/project/p1/roles",
        &admin,
        "",
    )
    .await;
    assert_eq!(roles.status, StatusCode::OK, "{:?}", roles.body);
    let roles = roles.json();
    let robots: Vec<&str> = roles["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|role| role["appliesToRobots"] == json!(true))
        .map(|role| role["name"].as_str().unwrap())
        .collect();
    assert_eq!(robots, ["administrator", "editor", "viewer"]);
}
