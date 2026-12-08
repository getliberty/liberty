//! The schema: migrations and the startup check, each on a fresh database
//! (`#[sqlx::test]`). The `documents` layout: `write/layout.rs`.

use liberty_groq::{AttrPath, Direction, Key, OrderKey};
use liberty_store::{SchemaMismatchKind, Store, StoreError, index_ddl};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use crate::fixture::{OPTIONS, store};
use crate::write::layout::{SYSTEM, dataset, insert};

/// Runs `sql` on its own connection, closed afterwards.
async fn execute(connect: &PgConnectOptions, sql: &'static str) {
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    sqlx::query(sql).execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();
}

/// The versions of the files in `migrations/` (`<version>_<name>.sql`):
/// the one list, read where the binary embeds it from.
fn shipped_versions() -> Vec<i64> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations");
    let mut versions: Vec<i64> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.split_once('_').unwrap().0.parse().unwrap()
        })
        .collect();
    versions.sort_unstable();
    versions
}

#[sqlx::test(migrations = false)]
async fn migrations_apply_on_empty_database(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    assert!(matches!(
        store.ensure_migrated().await,
        Err(StoreError::PendingMigrations(p)) if p == shipped_versions()
    ));
    store.migrate().await.unwrap();
    store.ensure_migrated().await.unwrap();
    // Idempotent.
    store.migrate().await.unwrap();
    store.ensure_migrated().await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn ensure_migrated_rejects_pending_migration(pool: PgPoolOptions, connect: PgConnectOptions) {
    execute(&connect, "DELETE FROM _sqlx_migrations WHERE version = 4").await;
    assert!(matches!(
        store(pool, &connect).ensure_migrated().await,
        Err(StoreError::PendingMigrations(p)) if p == [4]
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn ensure_migrated_rejects_unknown_migration(pool: PgPoolOptions, connect: PgConnectOptions) {
    execute(
        &connect,
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (99, 'from the future', true, '\\x00', 0)",
    )
    .await;
    assert!(matches!(
        store(pool, &connect).ensure_migrated().await,
        Err(StoreError::SchemaMismatch(SchemaMismatchKind::Unknown(v))) if v == [99]
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn pooled_connections_carry_the_statement_timeout(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = pool.connect_lazy_with(connect);
    let _store = Store::from_pool(pool.clone(), OPTIONS).unwrap();
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(timeout, "5s");
    // A pool that already holds a connection is refused.
    assert!(matches!(
        Store::from_pool(pool, OPTIONS),
        Err(StoreError::PoolInUse(_))
    ));
}

/// The `index_ddl` index an M1 server built for `order(title)`, before
/// migration 0041: over the inlined key.
const INLINED_KEY_INDEX: &str = "CREATE INDEX by_title ON public.documents \
     (dataset_id, type, liberty_sql.groq_sort_key(((body::jsonb) -> 'title')), id)";

/// Builds [`INLINED_KEY_INDEX`] and two documents whose titles UTF-16 and
/// code point order disagree on (U+E000, U+1F600) after the migrations
/// before 0040, runs those up to `through`, then reads the documents in a
/// fresh session ordered by `order_by` with the index forced: its plan and
/// the ids in order.
async fn ordered_through_index(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    through: i64,
    order_by: &str,
) -> (String, Vec<String>) {
    let pool = pool.connect_lazy_with(connect.clone());
    let migrations = |upto: i64| {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.migrations = migrator
            .migrations
            .iter()
            .filter(|m| m.version <= upto)
            .cloned()
            .collect();
        migrator
    };
    migrations(39).run(&pool).await.unwrap();
    sqlx::raw_sql(INLINED_KEY_INDEX)
        .execute(&pool)
        .await
        .unwrap();
    let ds = dataset(&pool).await;
    for (id, title) in [("a", "\u{E000}"), ("b", "\u{1F600}")] {
        let body = format!(r#"{{"_id":"{id}",{SYSTEM},"title":"{title}"}}"#);
        insert(&pool, ds, id, &body).await.unwrap();
    }
    migrations(through).run(&pool).await.unwrap();
    // A fresh session: PostgreSQL inlines the SQL function into both the
    // query and the index expression it caches per session, so only a new
    // session matches the index to the new key (and would read stale
    // entries if they were left).
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    sqlx::raw_sql("SET enable_seqscan = off; SET enable_sort = off; SET enable_bitmapscan = off")
        .execute(&mut conn)
        .await
        .unwrap();
    let query = format!("FROM documents WHERE dataset_id = $1 AND type = 't' ORDER BY {order_by}");
    let plan: Vec<String> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN SELECT id {query}")))
            .bind(ds)
            .fetch_all(&mut conn)
            .await
            .unwrap();
    let ids = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id {query}")))
        .bind(ds)
        .fetch_all(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    (plan.join("\n"), ids)
}

/// Migration 0040 changes `liberty_sql.groq_sort_key` (UTF-16 string
/// order, format-version byte), so it rebuilds every index over the old
/// key: afterwards an index scan returns U+1F600 before U+E000 (UTF-16
/// order), which a stale index (code point order) would not.
#[sqlx::test(migrations = false)]
async fn utf16_order_migration_rebuilds_sort_key_indexes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let order_by = "liberty_sql.groq_sort_key(((body::jsonb) -> 'title')), id";
    let (plan, ids) = ordered_through_index(pool, &connect, 40, order_by).await;
    assert!(
        plan.contains("by_title") && !plan.contains("Sort"),
        "{plan}"
    );
    assert_eq!(ids, ["b", "a"], "{plan}");
}

/// Migration 0041 rebuilds every index over the inlined key over
/// `groq_sort_key_exact`, under its own name, so the planner's spelling
/// (`index_ddl`'s expression) still reads it, in UTF-16 order.
#[sqlx::test(migrations = false)]
async fn exact_key_migration_moves_sort_key_indexes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let key = OrderKey {
        path: AttrPath::new(vec![Key::from("title")]),
        direction: Direction::Asc,
    };
    let index = index_ddl("by_title", &key).unwrap();
    let expression = index.statements()[0]
        .split_once("(dataset_id, type, ")
        .unwrap()
        .1;
    let order_by = expression.split_once(") WHERE ").unwrap().0;
    let (plan, ids) = ordered_through_index(pool, &connect, i64::MAX, order_by).await;
    assert!(
        plan.contains("by_title") && !plan.contains("Sort"),
        "{plan}"
    );
    assert_eq!(ids, ["b", "a"], "{plan}");
}
