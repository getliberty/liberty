//! The request path's caches read for `liberty.cache.*`
//! (`AppState::node_caches`): the same query text twice is one compile and
//! one reuse, a project's CORS origins one load and one reuse, each under
//! its closed `liberty.cache.name`; listeners' filters compile through the
//! same compiled queries, once per project.

use std::sync::Arc;

use liberty_api::telemetry::{Attribute, AttributeValue, NodeCaches};
use liberty_core::telemetry::{AttributeKey, ObservableCounter};
use liberty_core::{AclMode, DatasetScope};
use liberty_store::StoreOptions;
use liberty_testkit::{builder_with_store, spawn_server};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, ADMIN_TOKEN, HOST, TestTokens, dataset_in, store_over};

/// `instrument`'s point for the cache named `name`.
fn point(caches: &NodeCaches, instrument: ObservableCounter, name: &'static str) -> u64 {
    let mut points: Vec<(u64, Vec<Attribute>)> = Vec::new();
    caches.points(instrument, &mut |value, attributes| {
        points.push((value, attributes.to_vec()));
    });
    assert_eq!(points.len(), 4, "one point per cache: {points:?}");
    let wanted = Attribute {
        key: AttributeKey::LibertyCacheName,
        value: AttributeValue::Static(name),
    };
    let mut named = points
        .iter()
        .filter(|(_, attributes)| *attributes == [wanted]);
    let (value, _) = named.next().expect("a point for that cache");
    assert!(named.next().is_none());
    *value
}

#[sqlx::test]
async fn reused_queries_and_origins_count_as_hits(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store_over(pool.connect_lazy_with(connect), &StoreOptions::TEST, &[]).await;
    let state = builder_with_store(store)
        .auth(Arc::new(TestTokens(&[ADMIN_TOKEN])))
        .build()
        .unwrap();
    let caches = state.node_caches();
    let server = spawn_server(state).await;
    let path = "/v2025-02-19/data/query/d1?query=*[_type==%22post%22]._id";
    let headers = [ADMIN, ("origin", "https://studio.example")];
    for _ in 0..2 {
        assert_eq!(
            server.request("GET", HOST, path, &headers).await.status,
            200
        );
    }
    server.shutdown().await;

    for name in ["groq_compile", "cors_origins"] {
        assert_eq!(
            point(&caches, ObservableCounter::CacheMisses, name),
            1,
            "{name}"
        );
        assert_eq!(
            point(&caches, ObservableCounter::CacheHits, name),
            1,
            "{name}"
        );
        assert_eq!(point(&caches, ObservableCounter::CacheEvictions, name), 0);
    }
    let mut none = 0;
    caches.points(ObservableCounter::TransformCacheHits, &mut |_, _| none += 1);
    assert_eq!(none, 0, "only the cache instruments read these caches");
}

#[sqlx::test]
async fn listeners_of_one_filter_compile_it_once_per_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store_over(pool.connect_lazy_with(connect), &StoreOptions::TEST, &[]).await;
    let p2 = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    dataset_in(&store, &p2, AclMode::Public).await;
    let state = builder_with_store(store)
        .auth(Arc::new(TestTokens(&[ADMIN_TOKEN])))
        .build()
        .unwrap();
    let caches = state.node_caches();
    let server = spawn_server(state).await;
    let path = "/v2025-02-19/data/listen/d1?query=*[_type==%22post%22]";
    let mut streams = Vec::new();
    for host in [HOST, HOST, "p2.localhost"] {
        let stream = server.open_stream(host, path, &[ADMIN]).await;
        assert_eq!(stream.status, 200, "{host}");
        streams.push(stream);
    }
    drop(streams);
    server.shutdown().await;

    // p1's second listener reuses its first's compiled filter; p2's same
    // text is compiled for p2 (no entry is shared across projects).
    let compiles = point(&caches, ObservableCounter::CacheMisses, "groq_compile");
    let reuses = point(&caches, ObservableCounter::CacheHits, "groq_compile");
    assert_eq!((compiles, reuses), (2, 1));
}
