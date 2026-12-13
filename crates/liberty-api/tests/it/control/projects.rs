//! Projects, ACL, grants, features and `POST /projects/{id}` 404 (task R4, CS3).

mod authz;
mod dataset_edit;
mod datasets;
mod embeddings;
mod list;
pub(super) mod schemas;

use http::StatusCode;
use liberty_testkit::{TestServer, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::session::{self, BEARER, HOST, OTHER_HOST};

pub(super) async fn server(pool: PgPoolOptions, connect: PgConnectOptions) -> TestServer {
    spawn_server(session::with_database(pool, connect).await).await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_and_project_list(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let one = server
        .request("GET", HOST, "/v2025-02-19/projects/p1", &[BEARER])
        .await;
    assert_eq!(one.status, StatusCode::OK);
    insta::assert_json_snapshot!("project_p1", one.json());

    let list = server
        .request("GET", "localhost", "/v2025-02-19/projects", &[BEARER])
        .await;
    assert_eq!(list.json(), json!([one.json()]));

    let anonymous = server.get(HOST, "/v2025-02-19/projects/p1").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_unknown_is_sio_404_pnf(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    // The token is only valid for p1, so an unknown project is checked
    // without a session: the 404 still says "project not found".
    let response = server.get(OTHER_HOST, "/v2025-02-19/projects/p2").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    insta::assert_json_snapshot!(response.json());
}

/// A `{project}` segment that is not UTF-8 names no project: 404, like
/// every other malformed project id.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_segment_invalid_utf8_is_sio_404_pnf(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    for path in [
        "/v2025-02-19/projects/%FF",
        "/v2025-02-19/projects/%FF/datasets",
        "/v2025-02-19/projects/%FF/datasets/d1/query?query=1",
    ] {
        let response = server.request("GET", "localhost", path, &[BEARER]).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.json()["errorCode"], json!("SIO-404-PNF"), "{path}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn datasets_list_on_both_paths(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let by_project = server
        .request("GET", HOST, "/v2025-02-19/projects/p1/datasets", &[BEARER])
        .await;
    assert_eq!(by_project.status, StatusCode::OK);
    insta::assert_json_snapshot!("datasets_p1", by_project.json());
    let by_host = server
        .request("GET", HOST, "/v2025-02-19/datasets", &[BEARER])
        .await;
    assert_eq!(by_host.json(), by_project.json());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn datasets_addon_filter_returns_empty(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    for query in [
        "addonFor=d1",
        "datasetProfile=comments",
        "datasetProfile=comments&addonFor=d1",
    ] {
        let response = server
            .request(
                "GET",
                HOST,
                &format!("/v2025-02-19/projects/p1/datasets?{query}"),
                &[BEARER],
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{query}");
        assert_eq!(response.json(), json!([]), "{query}");
    }
}

/// `POST /v1/projects/{id}` is unrouted on the hosted API (404, oracle
/// fixture `project-post`); Liberty answers 404 with a JSON Boom body while
/// other unhandled methods (like `PUT`) keep 501.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn post_project_is_404_json_boom(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    for path in ["/v1/projects/n1f7y", "/v1/projects/p1"] {
        let response = server
            .send("POST", "localhost", path, &[BEARER], r#"{"hello":"world"}"#)
            .await;
        assert_eq!(
            response.status,
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            response.body
        );
        assert_eq!(
            response.json(),
            json!({"statusCode": 404, "error": "Not Found", "message": "Not found"}),
            "{path}"
        );
    }
    let put = server
        .request("PUT", "localhost", "/v1/projects/p1", &[BEARER])
        .await;
    assert_eq!(put.status, StatusCode::NOT_IMPLEMENTED);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn acl_lists_the_admin_grant(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let acl = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/projects/p1/datasets/d1/acl",
            &[BEARER],
        )
        .await;
    assert_eq!(acl.status, StatusCode::OK);
    insta::assert_json_snapshot!("acl_admin", acl.json());

    let anonymous = server
        .get(HOST, "/v2025-02-19/projects/p1/datasets/d1/acl")
        .await;
    assert_eq!(anonymous.json(), json!([]));
    let missing = server
        .request(
            "GET",
            HOST,
            "/v2025-02-19/projects/p1/datasets/nope/acl",
            &[BEARER],
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn grants_and_features(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(pool, connect).await;
    let grants = server
        .request("GET", HOST, "/v2025-02-19/projects/p1/grants", &[BEARER])
        .await;
    assert_eq!(grants.json(), json!({}));
    let features = server
        .request("GET", HOST, "/v2025-02-19/features", &[BEARER])
        .await;
    assert_eq!(features.json(), json!(["studioComments", "privateDataset"]));
    let project = server
        .request("GET", HOST, "/v2025-02-19/projects/p1", &[BEARER])
        .await;
    assert_eq!(project.json()["features"], features.json());
}
