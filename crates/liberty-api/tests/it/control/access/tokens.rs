//! Project tokens over the real token table: a token works on its own
//! project's host, or on the global host with its project's
//! `X-Sanity-Project-ID`, and nowhere else (401 `SIO-401-ANF`). Human
//! review: auth.

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{GLOBAL_HOST, HOST, dataset_in, issue, store, token_server};

const QUERY: &str = "/v2025-02-19/data/query/d1?query=count(*)";

fn bearer(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}

#[sqlx::test]
async fn token_of_project_a_is_401_on_project_b_host(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let other = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    dataset_in(&store, &other, AclMode::Private).await;
    let token = issue(&store, "p1", "editor").await;
    let server = token_server(store).await;
    let (name, value) = bearer(&token);
    let headers = [(name, value.as_str())];

    let own = server.request("GET", HOST, QUERY, &headers).await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.json());
    let other = server.request("GET", "p2.localhost", QUERY, &headers).await;
    assert_eq!(other.status, StatusCode::UNAUTHORIZED, "{}", other.json());
    assert_eq!(other.json()["errorCode"], json!("SIO-401-ANF"));
}

#[sqlx::test]
async fn token_on_global_host_needs_matching_project_header(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let token = issue(&store, "p1", "viewer").await;
    let server = token_server(store).await;
    let (name, value) = bearer(&token);
    let me = "/v2025-02-19/users/me";

    let bare = server
        .request("GET", GLOBAL_HOST, me, &[(name, value.as_str())])
        .await;
    assert_eq!(bare.status, StatusCode::UNAUTHORIZED, "{}", bare.json());
    for (project, status) in [("p1", StatusCode::OK), ("p2", StatusCode::UNAUTHORIZED)] {
        let headers = [(name, value.as_str()), ("x-sanity-project-id", project)];
        let response = server.request("GET", GLOBAL_HOST, me, &headers).await;
        assert_eq!(response.status, status, "{project}: {}", response.json());
    }
}
