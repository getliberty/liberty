//! Store integration tests run on a fresh PostgreSQL database per test.
//! Use `#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]` for the
//! current schema or `#[sqlx::test(migrations = false)]` for an empty database.

mod access;
mod addon;
mod assets;
mod catalog;
mod collaboration;
mod commit;
mod consistency;
mod fetch;
mod fixture;
mod gate;
mod history;
mod ids_sql;
mod import_resume;
mod manage;
mod mirror;
mod query;
mod queue;
mod release;
mod schema;
mod schema_snapshot;
mod seed;
mod studio_query_log;
mod write;
