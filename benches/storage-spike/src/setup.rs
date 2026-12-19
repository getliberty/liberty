//! Schema creation, data load, and the dataset facts printed at the top of the report.

use std::time::Instant;

use anyhow::{Context, Result};
use sqlx::{AssertSqlSafe, PgPool};

use crate::generate::{self, DATASET, Layout, PROJECT};

const SCHEMA: &str = include_str!("schema.sql");

fn section(name: &str) -> Result<&'static str> {
    let marker = format!("-- @section {name}\n");
    let start = SCHEMA.find(&marker).context("schema section")? + marker.len();
    let rest = &SCHEMA[start..];
    Ok(rest.find("-- @section").map_or(rest, |end| &rest[..end]))
}

/// Number of documents already loaded (0 if the table does not exist).
pub(crate) async fn existing_docs(pool: &PgPool) -> Result<i64> {
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('documents') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(0);
    }
    Ok(sqlx::query_scalar("SELECT count(*) FROM documents")
        .fetch_one(pool)
        .await?)
}

/// Drops and recreates everything, `COPY`s the documents, builds indexes, vacuums.
/// Returns human-readable load facts.
pub(crate) async fn load(pool: &PgPool, layout: &Layout) -> Result<Vec<String>> {
    let mut facts = Vec::new();
    let mut conn = pool.acquire().await?;
    sqlx::raw_sql(section("tables")?)
        .execute(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO dataset_seq VALUES ($1, $2, $3)")
        .bind(PROJECT)
        .bind(DATASET)
        .bind(i64::try_from(layout.total())?)
        .execute(&mut *conn)
        .await?;
    let t = Instant::now();
    let bytes = generate::load(&mut conn, layout).await?;
    facts.push(format!(
        "COPY of {} documents ({:.2} GB JSON text) took {:.1} s",
        layout.total(),
        bytes as f64 / 1e9,
        t.elapsed().as_secs_f64()
    ));
    sqlx::query("SET maintenance_work_mem = '1GB'")
        .execute(&mut *conn)
        .await?;
    for stmt in section("indexes")?
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let t = Instant::now();
        sqlx::raw_sql(AssertSqlSafe(stmt.to_owned()))
            .execute(&mut *conn)
            .await?;
        let first = stmt.lines().find(|l| !l.starts_with("--")).unwrap_or(stmt);
        facts.push(format!("`{first}` took {:.1} s", t.elapsed().as_secs_f64()));
    }
    let t = Instant::now();
    sqlx::query("VACUUM (ANALYZE) documents")
        .execute(&mut *conn)
        .await?;
    facts.push(format!(
        "VACUUM ANALYZE took {:.1} s",
        t.elapsed().as_secs_f64()
    ));
    Ok(facts)
}

/// Sizes and distributions of the loaded dataset.
pub(crate) async fn describe(pool: &PgPool) -> Result<Vec<String>> {
    let mut facts = Vec::new();
    let types: Vec<(String, i64)> =
        sqlx::query_as("SELECT type, count(*) FROM documents GROUP BY type ORDER BY 2 DESC")
            .fetch_all(pool)
            .await?;
    let list: Vec<String> = types.iter().map(|(t, n)| format!("{t} {n}")).collect();
    facts.push(format!("types: {}", list.join(", ")));
    let (drafts, avg, avg_stored): (i64, f64, f64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE id LIKE 'drafts.%'),
                avg(octet_length(doc::text))::float8, avg(pg_column_size(doc))::float8 FROM documents",
    )
    .fetch_one(pool)
    .await?;
    facts.push(format!(
        "drafts: {drafts}; avg document {avg:.0} B as JSON text, {avg_stored:.0} B stored (jsonb, after TOAST compression)"
    ));
    let sizes: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, pg_size_pretty(pg_total_relation_size(c.oid)) FROM pg_class c
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relname LIKE 'documents%' AND c.relkind IN ('r', 'i')
         ORDER BY pg_total_relation_size(c.oid) DESC",
    )
    .fetch_all(pool)
    .await?;
    let list: Vec<String> = sizes.iter().map(|(n, s)| format!("{n} {s}")).collect();
    facts.push(format!(
        "sizes (incl. TOAST for the table): {}",
        list.join(", ")
    ));
    let cats: Vec<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE type = 'article' GROUP BY doc->'category'->>'_ref' ORDER BY 1 DESC",
    )
    .fetch_all(pool)
    .await?;
    if let (Some(max), Some(min)) = (cats.first(), cats.last()) {
        let median = cats.get(cats.len() / 2).copied().unwrap_or_default();
        facts.push(format!(
            "articles per category: max {max}, median {median}, min {min} ({} categories)",
            cats.len()
        ));
    }
    Ok(facts)
}

/// Settings that matter for the numbers, as `name = value` lines.
pub(crate) async fn settings(pool: &PgPool) -> Result<Vec<String>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, setting || coalesce(' ' || unit, '') FROM pg_settings WHERE name IN (
           'server_version', 'io_method', 'io_workers', 'shared_buffers', 'work_mem', 'effective_cache_size',
           'max_connections', 'synchronous_commit', 'fsync', 'wal_level', 'max_wal_size', 'checkpoint_timeout',
           'random_page_cost', 'jit', 'max_parallel_workers_per_gather', 'default_toast_compression')
         ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(n, v)| format!("{n} = {v}"))
        .collect())
}

/// Runs one SQL statement (DDL, `VACUUM`, settings) on `pool`.
pub(crate) async fn exec(pool: &PgPool, sql: &str) -> Result<()> {
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await?;
    Ok(())
}
