//! The snapshot test and its guards (the module doc says why and how to update).

use std::io::ErrorKind;
use std::path::PathBuf;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use super::dump::{self, REGENERATE};
use crate::fixture::store;

/// Puts the snapshot test in rewrite mode. Its own variable, never insta's
/// (the api crate's insta snapshots must not rewrite this file); set by
/// `xtask`'s `schema_snapshot` command, the only way to regenerate.
const REWRITE_ENV: &str = "LIBERTY_BLESS_SCHEMA";

/// The generated snapshot, relative to the crate.
fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schema/current.sql")
}

/// Dumps the database behind `connect` (already migrated); fails naming any
/// object kind the dump cannot print.
async fn dump_of(connect: &PgConnectOptions) -> String {
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    let unsupported = dump::unsupported(&mut conn).await;
    assert!(
        unsupported.is_empty(),
        "the schema holds objects the snapshot cannot print: {unsupported:#?}; extend \
         tests/it/schema_snapshot/dump.rs (and dump/guard.rs) first"
    );
    let text = dump::dump(&mut conn).await;
    conn.close().await.unwrap();
    text
}

/// The first line where `committed` and `actual` differ, with its neighbours.
fn first_difference(committed: &str, actual: &str) -> String {
    let (old, new): (Vec<_>, Vec<_>) = (committed.lines().collect(), actual.lines().collect());
    let at = old
        .iter()
        .zip(&new)
        .position(|(a, b)| a != b)
        .unwrap_or(old.len().min(new.len()));
    let show = |lines: &[&str]| {
        lines
            .iter()
            .skip(at.saturating_sub(1))
            .take(4)
            .map(|line| format!("    {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "first difference at line {}:\n  committed:\n{}\n  migrated:\n{}",
        at + 1,
        show(&old),
        show(&new)
    )
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn current_schema_snapshot_matches_migrations(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let actual = dump_of(&connect).await;
    let path = snapshot_path();
    if std::env::var_os(REWRITE_ENV).is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let committed = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            panic!(
                "{} is missing: generate it with `{REGENERATE}`",
                path.display()
            )
        }
        Err(error) => panic!("cannot read {}: {error}", path.display()),
    };
    assert!(
        committed == actual,
        "{} is out of date with the migrations (or Postgres changed its deparse). Regenerate it, \
         never edit it: `{REGENERATE}`.\n{}",
        path.display(),
        first_difference(&committed, &actual)
    );
}

/// Two databases migrated from scratch have different oids and creation
/// order of internals, yet dump to the same text.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn current_schema_snapshot_is_stable_across_fresh_databases(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let first = dump_of(&connect).await;
    // Short: Postgres truncates names at 63 bytes, and sqlx's own are long.
    let twin = format!("liberty_twin_{}", std::process::id());
    let mut admin = PgConnection::connect_with(&connect).await.unwrap();
    // A run killed between CREATE and DROP leaves its twin behind.
    let drop = format!("DROP DATABASE IF EXISTS \"{twin}\" WITH (FORCE)");
    sqlx::query(sqlx::AssertSqlSafe(drop.clone()))
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{twin}\"")))
        .execute(&mut admin)
        .await
        .unwrap();
    let twin_connect = connect.clone().database(&twin);
    store(pool, &twin_connect).migrate().await.unwrap();
    let second = dump_of(&twin_connect).await;
    sqlx::query(sqlx::AssertSqlSafe(drop))
        .execute(&mut admin)
        .await
        .unwrap();
    admin.close().await.unwrap();
    assert_eq!(first, second);
}

/// The text must not depend on the connecting role's `search_path`: a name is
/// qualified by `pg_get_constraintdef` and friends only when it is not visible.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn current_schema_snapshot_ignores_the_session_search_path(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let plain = dump_of(&connect).await;
    let other = dump_of(
        &connect
            .clone()
            .options([("search_path", "liberty_write,public")]),
    )
    .await;
    assert_eq!(plain, other);
    assert!(
        !plain.contains("REFERENCES projects("),
        "unqualified reference"
    );
}

/// PostgreSQL keeps both kinds of generation expression in the same catalog
/// as ordinary defaults. The snapshot must preserve all three meanings.
#[sqlx::test(migrations = false)]
async fn schema_snapshot_distinguishes_virtual_stored_and_default_columns(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query(
        "CREATE TABLE public.computed (\
            source_value integer DEFAULT 1, \
            on_write integer GENERATED ALWAYS AS (source_value) STORED, \
            on_read integer GENERATED ALWAYS AS (source_value) VIRTUAL)",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    let text = dump::dump(&mut conn).await;
    conn.close().await.unwrap();
    for column in [
        "source_value integer DEFAULT 1",
        "on_write integer GENERATED ALWAYS AS (source_value) STORED",
        "on_read integer GENERATED ALWAYS AS (source_value) VIRTUAL",
    ] {
        assert!(text.contains(column), "missing {column} in {text}");
    }
}

/// A kind the dump cannot print is reported, not skipped.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unsupported_object_kinds_are_reported(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    assert_eq!(dump::unsupported(&mut conn).await, Vec::<String>::new());
    for (statement, kind) in [
        (
            "CREATE TYPE public.mood AS ENUM ('ok')",
            "type: public.mood",
        ),
        (
            "CREATE MATERIALIZED VIEW public.m AS SELECT 1 AS one",
            "relation of kind m: public.m",
        ),
    ] {
        sqlx::query(statement).execute(&mut conn).await.unwrap();
        let found = dump::unsupported(&mut conn).await;
        assert!(found.iter().any(|f| f == kind), "{kind}: {found:?}");
    }
    // A table is supported: only its row level security is not.
    sqlx::query("CREATE TABLE public.t (a int)")
        .execute(&mut conn)
        .await
        .unwrap();
    let found = dump::unsupported(&mut conn).await;
    assert!(found.iter().all(|f| !f.ends_with("public.t")), "{found:?}");
    sqlx::query("ALTER TABLE public.t ENABLE ROW LEVEL SECURITY")
        .execute(&mut conn)
        .await
        .unwrap();
    let found = dump::unsupported(&mut conn).await;
    assert!(
        found.contains(&"row level security: public.t".to_owned()),
        "{found:?}"
    );
}

/// A grant on a schema to a role other than `PUBLIC` is printed, with its
/// grant option, not dropped.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn schema_grants_to_named_roles_are_printed(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let role = format!("liberty_snapshot_role_{}", std::process::id());
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    for statement in [
        format!("DROP ROLE IF EXISTS {role}"),
        format!("CREATE ROLE {role}"),
        format!("GRANT USAGE ON SCHEMA liberty_sql TO {role} WITH GRANT OPTION"),
        format!("GRANT CREATE ON SCHEMA liberty_sql TO {role}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    let text = dump::dump(&mut conn).await;
    for statement in [
        format!("REVOKE ALL ON SCHEMA liberty_sql FROM {role}"),
        format!("DROP ROLE {role}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    assert!(
        text.contains(&format!(
            "GRANT USAGE ON SCHEMA liberty_sql TO {role} WITH GRANT OPTION;"
        )),
        "{text}"
    );
    assert!(text.contains(&format!("GRANT CREATE ON SCHEMA liberty_sql TO {role};")));
}
