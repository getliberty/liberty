//! Callers who may read nothing in a dataset never reach the project's
//! compiled queries (decision `2026-12-18-webhook-and-query-access`):
//! their answers are the same, but no lookup they make can tell them
//! which texts the project's readers ran. Queries and listeners alike
//! (the api's one check, `framework::compiled_queries_for`).

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_core::telemetry::CacheTally;
use liberty_core::{AclMode, DatasetScope};
use liberty_testkit::{builder_with_store, spawn_server};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::lake::{ADMIN, ADMIN_TOKEN, HOST, TestTokens, dataset_in, store};
use super::without_ms;

const QUERY: &str = "/v1/data/query/secret?query=count(*%5B_type%20%3D%3D%20%27post%27%5D)";
const BROKEN: &str = "/v1/data/query/secret?query=*%5B";

/// A listener on the private dataset, URL-encoded `*[_type == 'post']`.
const LISTEN: &str = "/v1/data/listen/secret?query=*%5B_type%20%3D%3D%20%27post%27%5D";

#[sqlx::test]
async fn outsiders_listen_through_their_own_compile(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, cache) = secret_lake(pool, connect).await;
    let tally = |misses| CacheTally {
        hits: 0,
        misses,
        evictions: 0,
    };
    let mut outsider = server.open_stream(HOST, LISTEN, &[]).await;
    assert_eq!(outsider.status, StatusCode::OK);
    assert!(outsider.next_event(Duration::from_secs(5)).await.is_some());
    assert_eq!(cache.stats(), tally(0), "an outsider never looks up");
    assert!(cache.is_empty(), "an outsider keeps nothing");
    let mut reader = server.open_stream(HOST, LISTEN, &[ADMIN]).await;
    assert_eq!(reader.status, StatusCode::OK);
    assert!(reader.next_event(Duration::from_secs(5)).await.is_some());
    assert_eq!(cache.stats(), tally(1), "a reader compiles and keeps");
}

/// A server whose project holds the private dataset `secret`, and its
/// compiled queries.
async fn secret_lake(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) -> (liberty_testkit::TestServer, Arc<liberty_groq::QueryCache>) {
    let store = store(pool, &connect, &[]).await;
    let secret = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "secret".parse().unwrap(),
    };
    dataset_in(&store, &secret, AclMode::Private).await;
    let state = builder_with_store(store)
        .auth(Arc::new(TestTokens(&[ADMIN_TOKEN])))
        .build()
        .unwrap();
    let cache = Arc::clone(state.compiled_queries());
    (spawn_server(state).await, cache)
}

#[sqlx::test]
async fn outsiders_compile_for_their_request_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, cache) = secret_lake(pool, connect).await;
    let tally = |hits, misses| CacheTally {
        hits,
        misses,
        evictions: 0,
    };

    let outsider = server.get(HOST, QUERY).await;
    assert_eq!(outsider.status, StatusCode::OK, "{:?}", outsider.body);
    assert_eq!(outsider.json()["result"], 0);
    assert_eq!(cache.stats(), tally(0, 0), "an outsider never looks up");
    assert!(cache.is_empty(), "an outsider keeps nothing");

    let reader = server.request("GET", HOST, QUERY, &[ADMIN]).await;
    assert_eq!(reader.status, StatusCode::OK, "{:?}", reader.body);
    assert_eq!(cache.stats(), tally(0, 1), "a reader compiles and keeps");

    let again = server.get(HOST, QUERY).await;
    assert_eq!(without_ms(again.json()), without_ms(outsider.json()));
    assert_eq!(cache.stats(), tally(0, 1), "nor finds what a reader kept");

    // A parse error reads the same either way.
    let broken = server.get(HOST, BROKEN).await;
    let broken_reader = server.request("GET", HOST, BROKEN, &[ADMIN]).await;
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    assert_eq!(broken.status, broken_reader.status);
    assert_eq!(broken.json(), broken_reader.json());
    assert_eq!(
        cache.stats(),
        tally(0, 2),
        "only the reader's error compiled through it"
    );

    // A public dataset's anonymous readers do read it: they share its queries.
    let public = "/v1/data/query/d1?query=count(*%5B_type%20%3D%3D%20%27post%27%5D)";
    assert_eq!(server.get(HOST, public).await.status, StatusCode::OK);
    assert_eq!(cache.stats(), tally(1, 2), "kept for the project");
}
