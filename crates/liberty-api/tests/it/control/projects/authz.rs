//! Who may call the dataset (create, edit, delete), embeddings, features and GraphQL-list
//! endpoints: anonymous callers, viewer, editor and administrator project
//! robots (`liberty token create`). One matrix, so moving a check from a
//! handler into the endpoint table (`AuthNeed`) is proven not to change a
//! status code (audit `api/authz-leftover-checks`; human review: auth).

use http::StatusCode;
use liberty_testkit::TestServer;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::control::session::HOST;
use crate::data::lake;

const ANONYMOUS: StatusCode = StatusCode::UNAUTHORIZED;
const DENIED: StatusCode = StatusCode::FORBIDDEN;

/// The robots of `p1`, lowest role first.
struct Robots {
    viewer: String,
    editor: String,
    admin: String,
}

async fn status(server: &TestServer, call: (&str, &str, &str, &str), token: Option<&str>) -> u16 {
    let (method, host, path, body) = call;
    let bearer = token.map(|token| format!("Bearer {token}"));
    let headers: Vec<(&str, &str)> = bearer
        .iter()
        .map(|value| ("authorization", value.as_str()))
        .collect();
    server
        .send(method, host, path, &headers, body)
        .await
        .status
        .as_u16()
}

/// Asserts `call` answers anonymous, viewer, editor and administrator
/// callers with these statuses.
async fn expect(
    server: &TestServer,
    robots: &Robots,
    call: (&str, &str, &str, &str),
    want: [StatusCode; 4],
) {
    let got = [
        status(server, call, None).await,
        status(server, call, Some(&robots.viewer)).await,
        status(server, call, Some(&robots.editor)).await,
        status(server, call, Some(&robots.admin)).await,
    ];
    assert_eq!(got, want.map(|code| code.as_u16()), "{call:?}");
}

async fn setup(pool: PgPoolOptions, connect: PgConnectOptions) -> (TestServer, Robots) {
    let store = lake::store(pool, &connect, &[]).await;
    let robots = Robots {
        viewer: lake::issue(&store, "p1", "viewer").await,
        editor: lake::issue(&store, "p1", "editor").await,
        admin: lake::issue(&store, "p1", "administrator").await,
    };
    (lake::token_server(store).await, robots)
}

#[sqlx::test]
async fn authz_any_project_robot_may_read(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, robots) = setup(pool, connect).await;
    let ok = StatusCode::OK;
    for call in [
        ("GET", HOST, "/v1/features", ""),
        ("GET", HOST, "/v1/datasets", ""),
        ("GET", "localhost", "/v1/projects/p1/datasets", ""),
        ("GET", HOST, "/v1/datasets/d1/settings/embeddings", ""),
        (
            "GET",
            "localhost",
            "/v1/projects/p1/datasets/d1/settings/embeddings",
            "",
        ),
        ("GET", HOST, "/v1/apis/graphql", ""),
    ] {
        expect(&server, &robots, call, [ANONYMOUS, ok, ok, ok]).await;
    }
}

#[sqlx::test]
async fn authz_only_dataset_managers_change_datasets_and_embeddings(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, robots) = setup(pool, connect).await;
    let disable = r#"{"enabled":false}"#;
    for path in [
        "/v1/datasets/d1/settings/embeddings",
        "/v1/projects/p1/datasets/d1/settings/embeddings",
    ] {
        let host = if path.starts_with("/v1/projects") {
            "localhost"
        } else {
            HOST
        };
        let put = ("PUT", host, path, disable);
        expect(
            &server,
            &robots,
            put,
            [ANONYMOUS, DENIED, DENIED, StatusCode::OK],
        )
        .await;
    }
    for (host, path) in [
        (HOST, "/v1/datasets/d2"),
        ("localhost", "/v1/projects/p1/datasets/d3"),
    ] {
        let create = ("PUT", host, path, "");
        expect(
            &server,
            &robots,
            create,
            [ANONYMOUS, DENIED, DENIED, StatusCode::CREATED],
        )
        .await;
        let edit = ("PATCH", host, path, r#"{"aclMode":"private"}"#);
        expect(
            &server,
            &robots,
            edit,
            [ANONYMOUS, DENIED, DENIED, StatusCode::OK],
        )
        .await;
        let delete = ("DELETE", host, path, "");
        expect(
            &server,
            &robots,
            delete,
            [ANONYMOUS, DENIED, DENIED, StatusCode::OK],
        )
        .await;
    }
}

/// The table refuses a caller before the handler reads the body: a role
/// that may not manage datasets gets 403 even for a malformed body (the
/// handler-side check answered the body's 400 first).
#[sqlx::test]
async fn authz_embeddings_refuses_before_reading_the_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, robots) = setup(pool, connect).await;
    let put = ("PUT", HOST, "/v1/datasets/d1/settings/embeddings", "{");
    let bad_request = StatusCode::BAD_REQUEST;
    expect(
        &server,
        &robots,
        put,
        [ANONYMOUS, DENIED, DENIED, bad_request],
    )
    .await;
}

/// An organization administrator's robot holds no project role: the data
/// plane (the project host's token check) and the management pipeline's
/// bearer admission give it the same answer for creating a dataset, a
/// refusal (decision `2026-12-18-authorization-fixes`).
#[sqlx::test]
async fn authz_an_organization_administrator_robot_creates_no_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = lake::store(pool, &connect, &[]).await;
    let token = organization_robot(&store, "administrator").await;
    let admin = lake::issue(&store, "p1", "administrator").await;
    let server = lake::token_server(store).await;
    let mut answers = Vec::new();
    for (host, path) in [
        (HOST, "/v1/datasets/d2"),
        ("localhost", "/v1/projects/p1/datasets/d2"),
    ] {
        answers.push(status(&server, ("PUT", host, path, ""), Some(&token)).await);
    }
    assert!(
        answers
            .iter()
            .all(|&code| code == ANONYMOUS.as_u16() || code == DENIED.as_u16()),
        "{answers:?}"
    );
    let bearer = format!("Bearer {admin}");
    let listed = server
        .request("GET", HOST, "/v1/datasets", &[("authorization", &bearer)])
        .await;
    let names: Vec<_> = listed
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].clone())
        .collect();
    assert_eq!(names, [serde_json::json!("d1")], "nothing created");
}

/// A robot of `p1`'s organization holding organization role `role`, and its
/// token.
async fn organization_robot(store: &liberty_store::Store, role: &str) -> String {
    use liberty_store::{NewRobot, RobotResourceKind};
    let token = liberty_auth::RobotToken::generate();
    let id: liberty_core::RobotId = "org-robot".parse().unwrap();
    let organization = liberty_store::DEFAULT_ORGANIZATION.as_str();
    let access = store.access();
    access
        .robots()
        .create(NewRobot {
            id: &id,
            label: "org robot",
            token_sha256: &token.sha256(),
            created_by: "<seed>",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: organization,
        })
        .await
        .unwrap();
    access
        .robot_memberships()
        .upsert(&id, RobotResourceKind::Organization, organization, &[role])
        .await
        .unwrap();
    token.expose().to_owned()
}
