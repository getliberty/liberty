//! The benchmark's database and data: a dedicated database (created and
//! dropped by [`database`], never the dev or e2e ones), the spike's
//! generator through `Store::import`, and the expression indexes of
//! `pushdown::index_ddl`.

mod database;

pub(crate) use database::Database;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use liberty_core::{AclMode, DatasetScope};
use liberty_groq::{AttrPath, Direction, Key, OrderKey};
use liberty_store::{
    DatasetHandle, DocumentBody, NewProject, PushdownMode, SortKeyIndex, SortKeyIndexes, Store,
    StoreConfig, StoreError, StoreOptions, index_ddl,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};
use storage_spike::generate::{Layout, document};
use storage_spike::progress;

/// The project every benchmark dataset lives in.
pub(crate) const PROJECT: &str = "benchproj";
/// The measured dataset.
pub(crate) const DATASET: &str = "bench";
/// A smaller dataset for parity checks when the measured one is too large
/// to read unpushed (pushdown off reads every document).
pub(crate) const PARITY_DATASET: &str = "parity";
/// Documents per `Store::import` call: one import is one transaction whose
/// `txn_log` row holds every mutation (PostgreSQL's 1 GiB field limit), so
/// the 1M-document load is split.
const IMPORT_CHUNK: u64 = 50_000;

/// The index keys of the read path: (index name, key path, direction).
/// `category._ref` and `publishedAt` serve the filtered list, `priority`
/// the order by `seo.meta.priority`.
const INDEXES: [(&str, &[&str], Direction); 3] = [
    ("bench_category_ref", &["category", "_ref"], Direction::Asc),
    ("bench_published_at", &["publishedAt"], Direction::Desc),
    (
        "bench_seo_priority",
        &["seo", "meta", "priority"],
        Direction::Desc,
    ),
];

fn read_options(pushdown: PushdownMode) -> StoreOptions {
    StoreOptions {
        statement_timeout: Duration::from_secs(30),
        // Production's default; above the request timeout (the API state's rule).
        idle_in_transaction_timeout: Duration::from_secs(90),
        pushdown,
        scan: liberty_core::Limits::DEFAULT.scan,
        write: liberty_core::Limits::DEFAULT.write,
        history: liberty_core::Limits::DEFAULT.history,
    }
}

/// A store over `url` with `pushdown`, a pool of `connections`, and
/// production's timeouts and limits (the defaults of `liberty_core::Limits`).
pub(crate) async fn open_store(
    url: &str,
    connections: u32,
    pushdown: PushdownMode,
) -> Result<Store> {
    let store = Store::connect(StoreConfig {
        database_url: liberty_store::DatabaseUrl::new(url.to_owned()),
        max_connections: connections,
        acquire_timeout: Duration::from_secs(5),
        options: read_options(pushdown),
    })
    .await?
    .with_pool_observer(crate::gate::counters::observer());
    Ok(store)
}

/// A store over a pool of the caller's options (tests: the `#[sqlx::test]`
/// database), with the same read options as [`open_store`].
#[cfg(test)]
pub(crate) fn open_pool_store(
    pool: PgPoolOptions,
    connect: &sqlx::postgres::PgConnectOptions,
    connections: u32,
    pushdown: PushdownMode,
) -> Store {
    let pool = pool
        .max_connections(connections)
        .connect_lazy_with(connect.clone());
    // A fresh lazy pool holds no connection, so `from_pool` accepts it.
    Store::from_pool(pool, read_options(pushdown))
        .expect("a fresh pool is accepted")
        .with_pool_observer(crate::gate::counters::observer())
}

/// A pool for DDL, statistics and settings (the store has no raw access).
pub(crate) async fn admin_pool(url: &str) -> Result<PgPool> {
    Ok(PgPoolOptions::new().max_connections(2).connect(url).await?)
}

/// `benchproj.<dataset>`.
pub(crate) fn scope(dataset: &str) -> Result<DatasetScope> {
    Ok(DatasetScope {
        project: PROJECT.parse()?,
        dataset: dataset.parse()?,
    })
}

/// Migrates the schema, creates the project and an (empty, public) dataset,
/// in the fresh database.
pub(crate) async fn create_dataset(store: &Store, dataset: &str) -> Result<DatasetHandle> {
    store.migrate().await?;
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            PROJECT.parse()?,
            "Read-path benchmark".to_owned(),
        ))
        .await?;
    let scope = scope(dataset)?;
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "read-path")
        .await?;
    Ok(store.dataset(&scope).await?)
}

/// Imports the generated documents of `layout` through `Store::import`
/// (the seed COPY path), in chunks of [`IMPORT_CHUNK`].
pub(crate) async fn import(
    store: &Store,
    ds: &DatasetHandle,
    layout: &Arc<Layout>,
) -> Result<Duration> {
    let started = Instant::now();
    let total = layout.total();
    for from in (0..total).step_by(usize::try_from(IMPORT_CHUNK)?) {
        let to = (from + IMPORT_CHUNK).min(total);
        let layout = Arc::clone(layout);
        // Generated lazily: the import pulls one batch at a time.
        let docs = (from..to).map(move |k| match document(&layout, k) {
            Ok(generated) => DocumentBody::from_json(generated.doc.to_string()),
            Err(error) => Err(StoreError::InvalidDocument {
                id: layout.id_at(k).0,
                reason: format!("{error:#}"),
            }),
        });
        store
            .import(ds, docs, "read-path")
            .await
            .with_context(|| format!("importing documents {from}..{to}"))?;
        progress(&format!("  imported {to} of {total} documents"));
    }
    Ok(started.elapsed())
}

fn order_key(path: &[&str], direction: Direction) -> OrderKey {
    OrderKey {
        path: AttrPath::new(path.iter().map(|key| Key::from(*key)).collect()),
        direction,
    }
}

/// The indexes of [`INDEXES`], from `pushdown::index_ddl` (never
/// hand-written: they must match the planner's expressions).
fn sort_key_indexes() -> Result<Vec<(&'static str, SortKeyIndex)>> {
    INDEXES
        .iter()
        .map(|(name, path, direction)| {
            index_ddl(name, &order_key(path, *direction))
                .map(|index| (*name, index))
                .with_context(|| format!("index_ddl refused {name}"))
        })
        .collect()
}

/// Builds the expression indexes, then `VACUUM (ANALYZE)`: the time it took
/// and the registry a store reads their split indexes through.
pub(crate) async fn create_indexes(pool: &PgPool) -> Result<(Duration, SortKeyIndexes)> {
    let started = Instant::now();
    let indexes = sort_key_indexes()?;
    for (name, index) in &indexes {
        progress(&format!("  creating index {name}"));
        for ddl in index.statements() {
            sqlx::query(AssertSqlSafe(ddl.clone()))
                .execute(pool)
                .await?;
        }
    }
    analyze(pool).await?;
    let registry = SortKeyIndexes::new(indexes.iter().map(|(_, index)| index));
    Ok((started.elapsed(), registry))
}

/// Fresh statistics and a visibility map after a bulk load.
pub(crate) async fn analyze(pool: &PgPool) -> Result<()> {
    sqlx::query("VACUUM (ANALYZE) documents")
        .execute(pool)
        .await
        .context("vacuum analyze documents")?;
    Ok(())
}

/// `server_version` and a few settings the numbers depend on.
pub(crate) async fn settings(pool: &PgPool) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for setting in [
        "server_version",
        "shared_buffers",
        "io_method",
        "max_parallel_workers_per_gather",
        "default_toast_compression",
    ] {
        let value: String = sqlx::query_scalar("SELECT current_setting($1)")
            .bind(setting)
            .fetch_one(pool)
            .await?;
        lines.push(format!("{setting} = {value}"));
    }
    Ok(lines)
}
