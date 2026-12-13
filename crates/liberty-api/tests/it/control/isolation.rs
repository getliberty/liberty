//! Security: a project host serves its own project only. CORS decides by
//! the host's project, so a path naming another project through it would
//! hand that project to the host's origins. Setup: the token is valid for
//! `p1` and `p3`, the Studio origin is allowed for `p1` only, both
//! projects exist.

use http::StatusCode;
use liberty_testkit::{TestResponse, TestServer, spawn_server};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::session::{self, BEARER, HOST, STUDIO};

const OTHER: &str = "p3";

async fn server(pool: PgPoolOptions, connect: PgConnectOptions) -> TestServer {
    let state = session::seeded(pool, connect, &[session::PROJECT, OTHER]).await;
    spawn_server(
        session::token_for(state, &[session::PROJECT, OTHER])
            .build()
            .unwrap(),
    )
    .await
}

fn assert_project_not_found(response: &TestResponse, request: &str) {
    assert_eq!(response.status, StatusCode::NOT_FOUND, "{request}");
    assert_eq!(response.json()["errorCode"], "SIO-404-PNF", "{request}");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_host_refuses_another_projects_path(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let headers = [BEARER, ("origin", STUDIO)];
    let base = "/v2025-02-19/projects/p3";
    let cases = [
        ("GET", String::new(), ""),
        ("GET", "/datasets".to_owned(), ""),
        ("GET", "/datasets/d1/acl".to_owned(), ""),
        ("GET", "/grants".to_owned(), ""),
        ("GET", "/users/me/preferences?keys=k".to_owned(), ""),
        (
            "PUT",
            "/users/me/preferences/k".to_owned(),
            r#"{"value":1}"#,
        ),
        ("DELETE", "/users/me/preferences/k".to_owned(), ""),
        (
            "PATCH",
            "/users/me/preferences".to_owned(),
            r#"{"data":[{"key":"k","add":[{"ref":"a"}],"at":"end"}]}"#,
        ),
        // Inert and not-yet-implemented rows follow the same rule.
        ("GET", "/roles".to_owned(), ""),
        (
            "GET",
            "/datasets/d1/embeddings-index/settings".to_owned(),
            "",
        ),
        ("GET", "/no-such-endpoint".to_owned(), ""),
    ];
    for (method, rest, body) in cases {
        let path = format!("{base}{rest}");
        let response = server.send(method, HOST, &path, &headers, body).await;
        assert_project_not_found(&response, &format!("{method} {path}"));
    }
    // A percent-encoded id is the same id.
    let encoded = server
        .request("GET", HOST, "/v2025-02-19/projects/p%33", &headers)
        .await;
    assert_project_not_found(&encoded, "encoded p3");
    // Nothing was written to p3.
    let stored = server
        .request(
            "GET",
            "p3.localhost",
            "/v2025-02-19/projects/p3/users/me/preferences?keys=k",
            &[BEARER],
        )
        .await;
    assert_eq!(stored.json()["data"][0]["activeLevel"], "default");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn own_host_and_global_host_still_serve_the_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    for (host, path) in [
        (HOST, "/v2025-02-19/projects/p1"),
        ("p3.localhost", "/v2025-02-19/projects/p3"),
        ("localhost", "/v2025-02-19/projects/p3"),
    ] {
        let response = server.request("GET", host, path, &[BEARER]).await;
        assert_eq!(response.status, StatusCode::OK, "{host}{path}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_list_on_a_project_host_holds_that_project_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(pool, connect).await;
    let ids = |response: TestResponse| -> Vec<serde_json::Value> {
        response
            .json()
            .as_array()
            .unwrap()
            .iter()
            .map(|project| project["id"].clone())
            .collect()
    };
    let on_host = server
        .request("GET", HOST, "/v2025-02-19/projects", &[BEARER])
        .await;
    assert_eq!(ids(on_host), [json!("p1")]);
    let global = server
        .request("GET", "localhost", "/v2025-02-19/projects", &[BEARER])
        .await;
    assert_eq!(ids(global), [json!("p1"), json!("p3")]);
}
