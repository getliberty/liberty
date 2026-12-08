//! Migration 0070 on a database with a log: the sequenced transactions are
//! backfilled into `txn_docs`, a pending one is not (the trigger adds it
//! when it is stamped), and a sequenced transaction whose log row is
//! missing stops the migration instead of vanishing from history (review
//! W13 S5). The current trigger must also validate the whole batch before
//! expanding documents, including transactions that project no rows.

use sqlx::migrate::{Migrate as _, MigrateError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

use crate::fixture::MIGRATOR;
use crate::write::call::{Family, Write, commit_txn, sqlstate};

/// The history block's first migration.
const HISTORY_DOCS: i64 = 70;

/// A database migrated below 0070 whose dataset `d1` logged `t1` (stamped)
/// and `t2` (pending).
async fn log_before_0070(connect: &PgConnectOptions) -> (PgConnection, i32) {
    let mut conn = PgConnection::connect_with(connect).await.unwrap();
    let table = MIGRATOR.table_name.as_ref();
    conn.ensure_migrations_table(table).await.unwrap();
    for migration in MIGRATOR.iter().filter(|m| m.version < HISTORY_DOCS) {
        conn.apply(table, migration).await.unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO projects (project_id, display_name, organization_id) VALUES ('p1', 'P1', 'default');
         INSERT INTO datasets (project_id, name, acl_mode, created_by)
              VALUES ('p1', 'd1', 'public', 'u1');",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    let ds: i32 = sqlx::query_scalar("SELECT dataset_id FROM datasets")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let family = Family {
        bases: &["a"],
        read: &[],
    };
    let create = Write {
        op: "c",
        id: "a",
        expected: "",
    };
    commit_txn(&mut conn, ds, "t1", &family, &[create])
        .await
        .unwrap();
    sqlx::query("SELECT * FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .execute(&mut conn)
        .await
        .unwrap();
    let update = Write {
        op: "u",
        id: "a",
        expected: "t1",
    };
    let read = Family {
        bases: &["a"],
        read: &[("a", "t1")],
    };
    commit_txn(&mut conn, ds, "t2", &read, &[update])
        .await
        .unwrap();
    (conn, ds)
}

#[sqlx::test(migrations = false)]
async fn sequenced_log_is_backfilled(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let (mut conn, ds) = log_before_0070(&connect).await;
    MIGRATOR.run(&mut conn).await.unwrap();
    let rows: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT doc_id, txn_id, seq FROM txn_docs ORDER BY seq")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [("a".to_owned(), "t1".to_owned(), 1)],
        "t2 is pending"
    );
    sqlx::query("SELECT * FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .execute(&mut conn)
        .await
        .unwrap();
    let stamped: i64 = sqlx::query_scalar("SELECT count(*) FROM txn_docs WHERE txn_id = 't2'")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(stamped, 1, "the trigger adds it once stamped");
}

#[sqlx::test(migrations = false)]
async fn a_sequenced_transaction_without_its_log_row_stops_the_backfill(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (mut conn, _) = log_before_0070(&connect).await;
    sqlx::query("DELETE FROM txn_log WHERE txn_id = 't1'")
        .execute(&mut conn)
        .await
        .unwrap();
    match MIGRATOR.run(&mut conn).await {
        Err(MigrateError::ExecuteMigration(error, 70)) => {
            assert_eq!(sqlstate::<()>(Err(error)), "OL900");
        }
        other => panic!("the migration must fail with OL900: {other:?}"),
    }
}

/// The trigger checks the same: stamping a transaction whose log row is
/// gone fails the sequencer's cycle (`OL900`, nothing stamped) instead of
/// leaving it out of history.
#[sqlx::test(migrations = false)]
async fn stamping_without_a_log_row_is_ol900(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let (mut conn, ds) = log_before_0070(&connect).await;
    MIGRATOR.run(&mut conn).await.unwrap();
    sqlx::query("DELETE FROM txn_log WHERE txn_id = 't2'")
        .execute(&mut conn)
        .await
        .unwrap();
    let cycle = sqlx::query("SELECT * FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .execute(&mut conn)
        .await;
    assert_eq!(sqlstate(cycle), "OL900");
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM txn_pending")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(pending, 1, "nothing stamped");
}

/// A mixed batch. Empty document arrays still require a matching payload,
/// and a null author is legal. Inject rows so corruption tests can also
/// cover shapes the normal writer does not produce.
async fn mixed_batch(pool: &PgPool) -> i32 {
    let ds = crate::write::layout::dataset(pool).await;
    sqlx::query(
        "INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         VALUES ($1, 'pair', now(), '0/1', '{a,b}', '{old-a,old-b}'),
                ($1, 'empty', now(), '0/2', '{}', '{}')",
    )
    .bind(ds)
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT dataset_id, txn_id, committed_at, NULL, '[]', '{}' FROM public.txn_index;
         INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT dataset_id, hint_lsn, txn_id FROM public.txn_index;",
    )
    .execute(pool)
    .await
    .unwrap();
    ds
}

async fn stamp_batch(pool: &PgPool, ds: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT stamped FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .fetch_one(pool)
        .await
}

async fn assert_batch_refused(pool: &PgPool, ds: i32) {
    assert_eq!(sqlstate(stamp_batch(pool, ds).await), "OL900");
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.txn_pending),
                (SELECT count(*) FROM public.txn_seq),
                (SELECT count(*) FROM public.txn_docs)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(counts, (2, 0, 0), "the entire cycle must roll back");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stamping_projects_every_document_even_with_null_author(pool: PgPool) {
    let ds = mixed_batch(&pool).await;
    assert_eq!(stamp_batch(&pool, ds).await.unwrap(), 2);
    let docs: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT doc_id, prev_rev, author FROM public.txn_docs ORDER BY doc_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        docs,
        [
            ("a".into(), "old-a".into(), None),
            ("b".into(), "old-b".into(), None)
        ]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stamping_refuses_a_missing_index_in_a_mixed_batch(pool: PgPool) {
    let ds = mixed_batch(&pool).await;
    sqlx::query("DELETE FROM public.txn_index WHERE txn_id = 'empty'")
        .execute(&pool)
        .await
        .unwrap();
    assert_batch_refused(&pool, ds).await;
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stamping_refuses_a_payload_at_a_different_timestamp(pool: PgPool) {
    let ds = mixed_batch(&pool).await;
    sqlx::query("UPDATE public.txn_index SET committed_at = committed_at + interval '1s' WHERE txn_id = 'empty'")
        .execute(&pool)
        .await
        .unwrap();
    assert_batch_refused(&pool, ds).await;
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stamping_checks_empty_payloads_before_projecting_any_siblings(pool: PgPool) {
    let ds = mixed_batch(&pool).await;
    // Projection of the sibling would violate the txn_docs primary key.
    // The missing payload must still raise OL900 first and halt sequencing.
    sqlx::raw_sql(
        "DELETE FROM public.txn_log WHERE txn_id = 'empty';
         UPDATE public.txn_index SET doc_ids = '{a,a}' WHERE txn_id = 'pair';",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_batch_refused(&pool, ds).await;
}
