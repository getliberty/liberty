//! The M2 block (0007-0009) applied to a database that already holds
//! documents, in both orders a deployment meets: straight after M1, and
//! after the later blocks (0020-0049) that shipped before M2 did (review
//! M4). Bodies keep their exact text, `type`/`rev` keep their values, the
//! shadow is backfilled, and runtime indexes survive, those over the
//! shadow's fields moved onto `idx` (review L7).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use liberty_store::{Store, StoreError};
use sqlx::migrate::{Migrate as _, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};
use tokio::sync::Notify;

use crate::fixture::OPTIONS;

/// The M2 write path's migration block (decision
/// 2026-12-04-mgmt-plane-scope, "Migration blocks").
const M2_BLOCK: std::ops::RangeInclusive<i64> = 7..=9;

/// The blocks numbered after M2 that a deployment may hold before it.
const LATER_BLOCKS: std::ops::RangeInclusive<i64> = 20..=49;

/// Migrations in [`LATER_BLOCKS`] that replace an object of the M2 block (or
/// depend on M5's `0013`), so they ship after M2/M5 and can never precede
/// them: 0024 migrates and drops 0009's `project_tokens` (and references
/// 0013's `users`), and 0042 replaces 0008's `purge_dataset_rows` (review S5).
const REPLACES_M2: &[i64] = &[24, 42];

const BODY: &str = r#"{"_id":"a","_type":"t","_rev":"r1","z":1.50,"a":2,"_system":{"delete":true},"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z"}"#;

#[sqlx::test(migrations = false)]
async fn migrations_apply_on_m1_database(_pool: PgPoolOptions, connect: PgConnectOptions) {
    upgrade(&connect, false).await;
}

#[sqlx::test(migrations = false)]
async fn migrations_apply_after_the_later_blocks(_pool: PgPoolOptions, connect: PgConnectOptions) {
    upgrade(&connect, true).await;
}

/// Applies M1, seeds a document and two runtime indexes as M1's
/// `index_ddl` spelled them, optionally applies the later blocks, then
/// every remaining migration, and checks the result.
async fn upgrade(connect: &PgConnectOptions, later_first: bool) {
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    let migrator: Migrator = sqlx::migrate!("./migrations");
    let table = migrator.table_name.as_ref();
    conn.ensure_migrations_table(table).await.unwrap();
    for migration in migrator.iter().filter(|m| m.version < *M2_BLOCK.start()) {
        conn.apply(table, migration).await.unwrap();
    }
    sqlx::raw_sql(
        r#"INSERT INTO projects (project_id, display_name) VALUES ('p1', 'P1');
           INSERT INTO datasets (project_id, name, acl_mode, created_by) VALUES ('p1', 'd1', 'public', 'u1');
           CREATE INDEX by_upd ON public.documents
             (dataset_id, type, (((body::jsonb) ->> '_updatedAt') COLLATE "C") DESC, id);
           CREATE INDEX by_title ON public.documents (dataset_id, type, ((body::jsonb) ->> 'title'), id);"#,
    )
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO documents (dataset_id, id, body, created_at, updated_at)
         SELECT dataset_id, 'a', $1::json, now(), now() FROM datasets",
    )
    .bind(BODY)
    .execute(&mut conn)
    .await
    .unwrap();
    if later_first {
        for migration in migrator
            .iter()
            .filter(|m| LATER_BLOCKS.contains(&m.version) && !REPLACES_M2.contains(&m.version))
        {
            conn.apply(table, migration).await.unwrap();
        }
    }
    migrator.run(&mut conn).await.unwrap();
    let row: (String, String, String, String) =
        sqlx::query_as("SELECT body, type, rev, idx::text FROM documents")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            BODY.to_owned(),
            "t".to_owned(),
            "r1".to_owned(),
            r#"{"_system": {"delete": true}, "_createdAt": "2026-01-01T00:00:00Z", "_updatedAt": "2026-01-02T00:00:00Z"}"#.to_owned(),
        )
    );
    let indexes: Vec<(String, String)> = sqlx::query_as(
        "SELECT indexrelid::regclass::text, pg_get_indexdef(indexrelid) FROM pg_index
          WHERE indexrelid::regclass::text IN ('by_upd', 'by_title') ORDER BY 1",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let on = |name: &str, key: &str| {
        (
            name.to_owned(),
            format!(
                "CREATE INDEX {name} ON public.documents USING btree (dataset_id, type, {key}, id)"
            ),
        )
    };
    assert_eq!(
        indexes,
        [
            on("by_title", "(((body)::jsonb ->> 'title'::text))"),
            on(
                "by_upd",
                r#"((idx ->> '_updatedAt'::text)) COLLATE "C" DESC"#
            ),
        ]
    );
    conn.close().await.unwrap();
}

/// Watches `pg_stat_activity` on its own connection for distinct backends
/// blocked behind `holder_pid` until `done` is set, notifying `first_wait`
/// on the first blocked backend observed.
async fn watch_blocked_backends(
    mut observer: PgConnection,
    holder_pid: i32,
    done: Arc<AtomicBool>,
    first_wait: Arc<Notify>,
) -> HashSet<i32> {
    let mut seen = HashSet::new();
    while !done.load(Ordering::Acquire) {
        let waiting: Vec<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity
              WHERE datname = current_database() AND $1 = ANY (pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_all(&mut observer)
        .await
        .unwrap();
        for waiter in waiting {
            if seen.insert(waiter) && seen.len() == 1 {
                first_wait.notify_one();
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    observer.close().await.unwrap();
    seen
}

/// An export snapshot holds ACCESS SHARE until its last page. M2 needs
/// ACCESS EXCLUSIVE for the layout change. A later reader must get a
/// turn while the export is still open, even when the upgrade gives up.
#[sqlx::test(migrations = false)]
async fn migration_yields_to_readers_during_export(pool: PgPoolOptions, connect: PgConnectOptions) {
    let db = pool.connect_lazy_with(connect.clone());
    let store = Store::from_pool(db.clone(), OPTIONS).unwrap();
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::migrate!("./migrations")
        .run_to(*M2_BLOCK.start() - 1, &mut conn)
        .await
        .unwrap();
    let mut export = conn.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *export)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid(), count(*) FROM public.documents")
        .fetch_one(&mut *export)
        .await
        .unwrap();
    // Pre-connect the observer and reader on dedicated sessions so neither
    // competes with `store.migrate()` for pool slots or cold TCP connects.
    let observer = PgConnection::connect_with(&connect).await.unwrap();
    let mut reader_conn = PgConnection::connect_with(&connect).await.unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let first_wait = Arc::new(Notify::new());

    let watch = watch_blocked_backends(observer, pid, Arc::clone(&done), Arc::clone(&first_wait));
    let reader = async {
        first_wait.notified().await;
        let read = sqlx::query("SELECT 1 FROM public.documents LIMIT 1").execute(&mut reader_conn);
        tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .expect("the waiting upgrade blocked a new reader")
            .unwrap();
        reader_conn.close().await.unwrap();
    };
    let upgrade = async {
        let result = tokio::time::timeout(Duration::from_secs(15), store.migrate()).await;
        done.store(true, Ordering::Release);
        first_wait.notify_one();
        result
    };
    let (result, observed, ()) = tokio::join!(upgrade, watch, reader);
    let result = result.expect("the upgrade never gave up its lock request");
    assert!(matches!(
        result,
        Err(StoreError::MigrationBlocked(sqlx::migrate::MigrateError::ExecuteMigration(_, version)))
            if version == *M2_BLOCK.start()
    ));
    assert!(
        observed.len() >= 2,
        "expected the migrator to retry after yielding, saw only {} blocked backend(s): {observed:?}",
        observed.len()
    );
    export.rollback().await.unwrap();
    conn.close().await.unwrap();
    store.migrate().await.unwrap();
    store.ensure_migrated().await.unwrap();
}
