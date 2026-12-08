//! A test dataset for the query tests: stores with pushdown on and off over
//! one fresh database, documents inserted straight into `documents`, and
//! `PgSource`s run on a blocking thread as the API runs them.

use std::collections::HashMap;
use std::time::Duration;

use liberty_core::{AclMode, DatasetScope, Limits, Perspective};
use liberty_store::{DatasetHandle, PgSource, PushdownMode, ReadAccess, Store, StoreOptions};
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, TestCaseError, TestRunner};
use serde_json::{Value as Json, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::runtime::Handle;

/// System fields every stored body needs (the `documents` check constraints).
pub(crate) fn with_system(id: &str, mut doc: Json) -> Json {
    let object = doc.as_object_mut().expect("documents are objects");
    object.insert("_id".into(), json!(id));
    object.entry("_type").or_insert(json!("t"));
    object.entry("_rev").or_insert(json!("r1"));
    object
        .entry("_createdAt")
        .or_insert(json!("2026-01-01T00:00:00Z"));
    object
        .entry("_updatedAt")
        .or_insert(json!("2026-01-01T00:00:00Z"));
    doc
}

/// One database, a dataset, and a store per pushdown mode (plus one with
/// a small scan limit).
pub(crate) struct Fixture {
    pub(crate) on: Store,
    pub(crate) off: Store,
    /// Pushdown on; an evaluation may read [`LIMITED_ROWS`] rows.
    pub(crate) limited: Store,
    pub(crate) pool: PgPool,
    pub(crate) dataset: DatasetHandle,
}

/// `max_rows` of [`Fixture::limited`].
pub(crate) const LIMITED_ROWS: u64 = 100;

fn options(pushdown: PushdownMode) -> StoreOptions {
    StoreOptions {
        statement_timeout: Duration::from_secs(30),
        pushdown,
        ..StoreOptions::TEST
    }
}

/// The project every fixture dataset belongs to.
const PROJECT: &str = "p1";

/// Creates public datasets `names` of [`PROJECT`] in one statement; the
/// handles come back in the order of `names`.
async fn create_datasets(pool: &PgPool, names: &[String]) -> Vec<DatasetHandle> {
    let created: Vec<(i32, String)> = sqlx::query_as(
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         SELECT $1, name, 'public', 'u1' FROM unnest($2::text[]) AS t(name)
         RETURNING dataset_id, name",
    )
    .bind(PROJECT)
    .bind(names)
    .fetch_all(pool)
    .await
    .unwrap();
    let ids: HashMap<String, i32> = created.into_iter().map(|(id, name)| (name, id)).collect();
    names
        .iter()
        .map(|name| DatasetHandle {
            id: ids[name],
            scope: DatasetScope {
                project: PROJECT.parse().unwrap(),
                dataset: name.parse().unwrap(),
            },
            acl_mode: AclMode::Public,
        })
        .collect()
}

impl Fixture {
    pub(crate) async fn new(pool: PgPoolOptions, connect: PgConnectOptions) -> Self {
        let store = |options| {
            Store::from_pool(pool.clone().connect_lazy_with(connect.clone()), options).unwrap()
        };
        let on = store(options(PushdownMode::On));
        let off = store(options(PushdownMode::Off));
        let mut small = options(PushdownMode::On);
        small.scan.max_rows = LIMITED_ROWS;
        let limited = store(small);
        let raw = pool.connect_lazy_with(connect);
        sqlx::query(
            "INSERT INTO projects (project_id, organization_id, display_name)
             VALUES ($1, 'default', $1)",
        )
        .bind(PROJECT)
        .execute(&raw)
        .await
        .unwrap();
        let dataset = create_datasets(&raw, &["d1".to_owned()]).await.remove(0);
        Self {
            on,
            off,
            limited,
            pool: raw,
            dataset,
        }
    }

    /// Creates public datasets `names` of the fixture's project in one
    /// statement, in order.
    pub(crate) async fn create_datasets(&self, names: &[String]) -> Vec<DatasetHandle> {
        create_datasets(&self.pool, names).await
    }

    /// Inserts `docs` (each with its `_id`) into the fixture's dataset.
    pub(crate) async fn insert(&self, docs: &[Json]) {
        self.insert_into(self.dataset.id, docs).await;
    }

    /// Inserts `docs` (each with its `_id`), bodies as written, into
    /// dataset `dataset_id` in one statement.
    pub(crate) async fn insert_into(&self, dataset_id: i32, docs: &[Json]) {
        let ids: Vec<&str> = docs
            .iter()
            .map(|doc| doc["_id"].as_str().expect("documents have an _id"))
            .collect();
        let bodies: Vec<String> = docs.iter().map(Json::to_string).collect();
        sqlx::query(
            "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
             SELECT $1, id, body::jsonb ->> '_type', body::jsonb ->> '_rev', body,
                    liberty_sql.shadow(body::jsonb), now(), now()
             FROM unnest($2::text[], $3::text[]) AS t(id, body)",
        )
        .bind(dataset_id)
        .bind(&ids)
        .bind(&bodies)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Removes every document (between property-test cases).
    pub(crate) async fn clear(&self) {
        sqlx::query("DELETE FROM documents WHERE dataset_id = $1")
            .bind(self.dataset.id)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

/// Runs a proptest of `cases` cases (inputs from the strategy `strategy`
/// builds) on a blocking thread (so `test` can
/// use `PgSource`s and `Handle::block_on`); a failure panics with the
/// shrunk input.
pub(crate) async fn proptest<S>(
    cases: u32,
    strategy: impl FnOnce() -> S + Send + 'static,
    test: impl Fn(S::Value) -> Result<(), TestCaseError> + Send + 'static,
) where
    S: Strategy,
{
    tokio::task::spawn_blocking(move || {
        let config = Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        };
        if let Err(error) = TestRunner::new(config).run(&strategy(), test) {
            panic!("{error}");
        }
    })
    .await
    .unwrap();
}

/// Runs `f` with a source of `store` on a blocking thread.
pub(crate) async fn with_source<R: Send + 'static>(
    store: &Store,
    dataset: &DatasetHandle,
    perspective: &Perspective,
    access: ReadAccess,
    f: impl FnOnce(&PgSource) -> R + Send + 'static,
) -> R {
    let source = open(store, dataset, perspective, access).await;
    tokio::task::spawn_blocking(move || f(&source))
        .await
        .unwrap()
}

/// A source of `store` over `dataset` with a fixed `access`, recording
/// its scans (`PgSource::take_explain`).
pub(crate) async fn open(
    store: &Store,
    dataset: &DatasetHandle,
    perspective: &Perspective,
    access: ReadAccess,
) -> PgSource {
    store
        .open_source(
            &dataset.scope,
            perspective,
            Limits::DEFAULT.query.memory,
            |_| access,
        )
        .await
        .unwrap()
        .explaining()
}

/// [`open`] from a blocking thread (inside `spawn_blocking`).
pub(crate) fn open_blocking(
    store: &Store,
    dataset: &DatasetHandle,
    perspective: &Perspective,
    access: ReadAccess,
) -> PgSource {
    Handle::current().block_on(open(store, dataset, perspective, access))
}
