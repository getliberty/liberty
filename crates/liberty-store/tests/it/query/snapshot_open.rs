//! Opening an evaluation's snapshot (`Store::open_source`, HARDEN-1): one
//! pooled connection for the whole evaluation, the dataset resolved inside
//! the snapshot, typed failures when it cannot open, and the scans it
//! records for `explain`.

use std::time::Duration;

use liberty_core::{AclMode, Limits, Perspective};
use liberty_groq::{DocumentSource, ScanRequest};
use liberty_store::{ReadAccess, Store, StoreError};
use serde_json::json;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, Postgres};

use super::dataset::{Fixture, open, with_system};
use super::plans::cases::bulk;
use crate::fixture::{OPTIONS, scope};

/// Gate: a by-id read is one checkout and three statements (the opening
/// batch, the dataset lookup in the snapshot, the documents), so the API's
/// query path makes no separate dataset round trip on a second connection.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_by_id_read_is_one_checkout_and_three_statements(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool.clone(), connect.clone()).await;
    bulk(&fixture).await;
    // One connection, and no waiting for a second one.
    let single = pool
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy_with(connect);
    let store = Store::from_pool(single.clone(), OPTIONS).unwrap();
    let source = open(&store, &fixture.dataset, &Perspective::Raw, ReadAccess::All).await;
    assert_eq!((single.size(), single.num_idle()), (1, 0));
    let (found, statements) = tokio::task::spawn_blocking(move || {
        let found = source.get(&["doc1"]).unwrap();
        (
            found.iter().filter(|doc| doc.is_some()).count(),
            source.statements(),
        )
    })
    .await
    .unwrap();
    assert_eq!((found, statements), (1, 3));
}

/// The access is decided from the ACL mode the snapshot reads.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_access_comes_from_the_snapshot_acl_mode(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    sqlx::query("UPDATE datasets SET acl_mode = 'private' WHERE dataset_id = $1")
        .bind(fixture.dataset.id)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let mut seen = None;
    let opened = fixture
        .on
        .open_source(
            &fixture.dataset.scope,
            &Perspective::Raw,
            Limits::DEFAULT.query.memory,
            |acl| {
                seen = Some(acl);
                ReadAccess::All
            },
        )
        .await;
    assert!(opened.is_ok());
    assert_eq!(seen, Some(AclMode::Private));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_missing_dataset_or_project_is_typed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let opened = |project: &'static str, dataset: &'static str| {
        let store = fixture.on.clone();
        async move {
            store
                .open_source(
                    &scope(project, dataset),
                    &Perspective::Raw,
                    Limits::DEFAULT.query.memory,
                    |_| ReadAccess::All,
                )
                .await
                .err()
        }
    };
    assert!(matches!(
        opened("p1", "nope").await,
        Some(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        opened("nope", "d1").await,
        Some(StoreError::ProjectNotFound)
    ));
}

/// No free connection within the acquire timeout is load, typed.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_exhausted_pool_is_overloaded(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect.clone()).await;
    // The short timeout must bound only the acquisition that fails, but a
    // pool has one timeout and `acquire` opens a connection under it. So
    // `min_connections` opens the pool's one connection (sqlx's maintenance
    // task, which has no acquire deadline) and `try_acquire` checks it out.
    // A standalone pool: a `#[sqlx::test]` pool borrows its permits from the
    // shared parent pool, which leaves `min_connections` none to open with.
    let single = PgPoolOptions::new()
        .max_connections(1)
        .min_connections(1)
        // Without these the maintenance task waits a reap period to start.
        .idle_timeout(None)
        .max_lifetime(None)
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy_with(connect);
    let store = Store::from_pool(single.clone(), OPTIONS).unwrap();
    let held = checked_out_once_open(&single).await;
    assert_eq!((single.size(), single.num_idle()), (1, 0));
    let opened = store
        .open_source(
            &fixture.dataset.scope,
            &Perspective::Raw,
            Limits::DEFAULT.query.memory,
            |_| ReadAccess::All,
        )
        .await;
    assert!(matches!(opened, Err(StoreError::Overloaded(_))));
    // The test database is dropped after the test, which an open session blocks.
    drop((opened, held, store));
    single.close().await;
}

/// The connection `min_connections` opens in `pool`, checked out.
async fn checked_out_once_open(pool: &PgPool) -> PoolConnection<Postgres> {
    let opened = async {
        loop {
            if let Some(conn) = pool.try_acquire() {
                return conn;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), opened)
        .await
        .expect("the pool opened no connection within 60 s")
}

/// `explain=true` (task R2): a source records its scans only when asked,
/// so a query without `explain` copies no SQL.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_source_records_its_scans_only_when_asked(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    fixture.insert(&[with_system("a", json!({}))]).await;
    let open_raw = || {
        fixture.on.open_source(
            &fixture.dataset.scope,
            &Perspective::Raw,
            Limits::DEFAULT.query.memory,
            |_| ReadAccess::All,
        )
    };
    let (plain, explaining) = (
        open_raw().await.unwrap(),
        open_raw().await.unwrap().explaining(),
    );
    let recorded = tokio::task::spawn_blocking(move || {
        [plain, explaining].map(|source| {
            let read = source.scan(&ScanRequest::everything()).unwrap().docs;
            assert!(read.count() > 0);
            // Moved out: a second take finds nothing.
            (source.take_explain().len(), source.take_explain().len())
        })
    })
    .await
    .unwrap();
    assert_eq!(recorded, [(0, 0), (1, 0)]);
}
