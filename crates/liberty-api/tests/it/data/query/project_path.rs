//! `/projects/{project}/datasets/{dataset}/query`: the query endpoint
//! addressed through the global host's project path, and whose token it
//! accepts there.

use std::sync::Arc;

use http::StatusCode;
use liberty_core::{AclMode, DatasetScope};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::lake::{
    ADMIN, GLOBAL_HOST, HOST, P1_ADMIN, TestTokens, dataset_in, server, server_with, store,
};
use super::{JSON, without_ms};

/// `client.fetch` of a `dataset` resource on the global host
/// (`useProjectHostname: false`) addresses the dataset through
/// `/projects/{project}/datasets/{dataset}/query`: the same endpoint.
#[sqlx::test]
async fn query_project_path_equals_project_host(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let by_host = server
        .get(HOST, "/v1/data/query/d1?query=1%2B2&returnQuery=false")
        .await;
    assert_eq!(by_host.status, StatusCode::OK);
    for host in [GLOBAL_HOST, HOST] {
        let get = server
            .get(
                host,
                "/v1/projects/p1/datasets/d1/query?query=1%2B2&returnQuery=false",
            )
            .await;
        assert_eq!(get.status, StatusCode::OK, "{host}: {:?}", get.body);
        assert_eq!(without_ms(get.json()), without_ms(by_host.json()), "{host}");
        let post = server
            .send(
                "POST",
                host,
                "/v1/projects/p1/datasets/d1/query",
                &[JSON],
                r#"{"query": "1+2"}"#,
            )
            .await;
        assert_eq!(post.status, StatusCode::OK, "{host}: {:?}", post.body);
        assert_eq!(post.json()["result"], json!(3), "{host}");
    }
    // A project host serves only its own project (`ProjectPath`).
    let foreign = server
        .get("p2.localhost", "/v1/projects/p1/datasets/d1/query?query=1")
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let unknown = server
        .get(GLOBAL_HOST, "/v1/projects/p1/datasets/nope/query?query=1")
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    // Credentials are checked for the path's project.
    let wrong = server
        .request(
            "GET",
            GLOBAL_HOST,
            "/v1/projects/p1/datasets/d1/query?query=1",
            &[("authorization", "Bearer wrong")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
}

/// Security: on the global host, a token of project p1 naming an existing
/// project p2 in the path is authenticated for p2, so it is refused.
#[sqlx::test]
async fn query_project_path_refuses_another_projects_token(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let p2 = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&store, &p2, AclMode::Private).await;
    let server = server_with(store, |state| state.auth(Arc::new(TestTokens(&[P1_ADMIN])))).await;
    let own = server
        .request(
            "GET",
            GLOBAL_HOST,
            "/v1/projects/p1/datasets/d1/query?query=1",
            &[ADMIN],
        )
        .await;
    assert_eq!(own.status, StatusCode::OK, "{:?}", own.body);
    for method in ["GET", "POST"] {
        let other = server
            .send(
                method,
                GLOBAL_HOST,
                "/v1/projects/p2/datasets/d2/query?query=1",
                &[ADMIN, JSON],
                r#"{"query": "1"}"#,
            )
            .await;
        assert_eq!(other.status, StatusCode::UNAUTHORIZED, "{method}");
    }
}
