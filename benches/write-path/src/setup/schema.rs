//! Installs the schema of one run: the store migrations (the one home of
//! `datasets`, the transaction tables and the adopted D* functions), then
//! the bench's own SQL of `benches/write-path/sql/`, then the layout, the
//! write path and the catalog rows.

use std::time::Duration;

use anyhow::{Context, Result};
use liberty_core::{AclMode, DatasetScope, Limits};
use liberty_store::{NewProject, PushdownMode, Store, StoreOptions};
use sqlx::postgres::PgPoolOptions;

use super::db::BenchDb;
use crate::cli::{DocIdsIndex, WritePath};
use crate::layout::Layout;

const CANDIDATE_SCHEMA: &str = include_str!("../../sql/candidate_schema.sql");
const FALLBACK_FUNCTIONS: &str = include_str!("../../sql/fallback_functions.sql");

/// The project every bench dataset belongs to.
const PROJECT: &str = "benchwp";

/// What one run's schema looks like.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SchemaSpec {
    /// The `documents` layout.
    pub(crate) layout: Layout,
    /// D* or A (A adds `documents.seq`).
    pub(crate) path: WritePath,
    /// How `txn_index.doc_ids` is indexed (B7).
    pub(crate) doc_ids_index: DocIdsIndex,
    /// How many datasets (G3: 8).
    pub(crate) datasets: usize,
}

/// Installs `spec` into `db`; returns the dataset ids, in name order.
/// Database-level session settings apply to connections opened later, so
/// the installing pool is closed before this returns.
pub(crate) async fn install(db: &BenchDb, spec: SchemaSpec) -> Result<Vec<i32>> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(db.options().application_name("bench-install"));
    let store = Store::from_pool(pool.clone(), store_options())?;
    store.migrate().await.context("store migrations")?;
    sqlx::raw_sql(CANDIDATE_SCHEMA)
        .execute(&pool)
        .await
        .context("sql/candidate_schema.sql")?;
    sqlx::raw_sql(FALLBACK_FUNCTIONS)
        .execute(&pool)
        .await
        .context("sql/fallback_functions.sql")?;
    sqlx::query("SELECT liberty_write.install_layout($1, $2)")
        .bind(spec.layout.sql_name())
        .bind(spec.layout.doc_expr())
        .execute(&pool)
        .await
        .context("install_layout")?;
    sqlx::query("SELECT liberty_write.install_write_doc($1)")
        .bind(spec.layout.sql_name())
        .execute(&pool)
        .await
        .context("install_write_doc")?;
    if spec.path == WritePath::SingleWriter {
        sqlx::query("SELECT liberty_write.install_single_writer()")
            .execute(&pool)
            .await?;
    }
    sqlx::query("SELECT liberty_write.set_doc_ids_index($1)")
        .bind(spec.doc_ids_index.sql_name())
        .execute(&pool)
        .await?;
    let ids = catalog(&store, spec.datasets).await?;
    pool.close().await;
    Ok(ids)
}

async fn catalog(store: &Store, datasets: usize) -> Result<Vec<i32>> {
    let project = PROJECT.parse()?;
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            PROJECT.parse()?,
            "write-path bench".to_owned(),
        ))
        .await?;
    let mut ids = Vec::with_capacity(datasets);
    for n in 1..=datasets {
        let scope = DatasetScope {
            project: Clone::clone(&project),
            dataset: format!("ds{n}").parse()?,
        };
        store
            .catalog()
            .create_dataset(&scope, AclMode::Private, None, "write-path-bench")
            .await?;
        ids.push(store.dataset(&scope).await?.id);
    }
    Ok(ids)
}

/// Read options of the installing store; only migrations run through it.
fn store_options() -> StoreOptions {
    StoreOptions {
        statement_timeout: Duration::from_secs(600),
        idle_in_transaction_timeout: Duration::from_secs(60),
        pushdown: PushdownMode::On,
        scan: Limits::DEFAULT.scan,
        write: Limits::DEFAULT.write,
        history: Limits::DEFAULT.history,
    }
}
