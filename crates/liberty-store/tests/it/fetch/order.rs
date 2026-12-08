//! Fetch results: request order, omissions and all versions.

use liberty_core::AclMode;
use liberty_store::{Fetched, ReadAccess};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{expect, request, seeded, summary};
use crate::fixture::store;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_returns_request_order_and_omits_missing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = seeded(&store, AclMode::Public, &["a", "b", "drafts.a"]).await;
    let fetched = store
        .fetch_in(
            &handle.scope,
            &request(&["b", "x", "a", "b", "drafts.a"], false),
            |_| ReadAccess::All,
        )
        .await
        .unwrap();
    assert_eq!(
        summary(&fetched),
        expect(&[
            ("found", "b"),
            ("existence", "x"),
            ("found", "a"),
            ("found", "drafts.a")
        ])
    );
    // Bodies pass through exactly as stored.
    let stored: String = sqlx::query_scalar("SELECT body::text FROM documents WHERE id = 'b'")
        .fetch_one(&mut sqlx::PgConnection::connect_with(&connect).await.unwrap())
        .await
        .unwrap();
    assert!(matches!(&fetched[0], Fetched::Found { body, .. } if body.as_json() == stored));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_include_all_versions_returns_draft_and_versions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ids = [
        "a",
        "drafts.a",
        "versions.r2.a",
        "versions.r1.a",
        "b",
        "drafts.b",
        "drafts.c",
    ];
    let handle = seeded(&store, AclMode::Public, &ids).await;
    let fetched = store
        .fetch_in(
            &handle.scope,
            &request(&["drafts.b", "a", "c", "b"], true),
            |_| ReadAccess::All,
        )
        .await
        .unwrap();
    assert_eq!(
        summary(&fetched),
        expect(&[
            ("found", "drafts.b"),
            ("found", "a"),
            ("found", "drafts.a"),
            ("found", "versions.r1.a"),
            ("found", "versions.r2.a"),
            // A missing published id still brings its stored variants.
            ("existence", "c"),
            ("found", "drafts.c"),
            // `drafts.b` was requested, so it is not repeated.
            ("found", "b"),
        ])
    );
    // Without the flag, only what was asked for.
    let plain = store
        .fetch_in(&handle.scope, &request(&["a"], false), |_| ReadAccess::All)
        .await
        .unwrap();
    assert_eq!(summary(&plain), expect(&[("found", "a")]));
}
