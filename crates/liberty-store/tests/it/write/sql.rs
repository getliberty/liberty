//! The write path's SQL (migration 0008): the lock key space, the dataset
//! children that carry no foreign key and their purge, the log's
//! compression, and the sequencer's chain assertion (postgres audit, batch
//! W1-a; W1 review). Two-session interleavings are in `race`.

use sqlx::{Connection as _, PgConnection, PgPool};

use super::call::{Family, Write, commit_txn, sqlstate};
use super::layout::dataset;
use crate::queue::support::queue_index_reads;

/// Commits one created document `id` in transaction `txn` on `conn`,
/// holding its family lock.
async fn commit(
    conn: &mut PgConnection,
    ds: i32,
    txn: &str,
    id: &str,
) -> Result<String, sqlx::Error> {
    let family = Family {
        bases: &[id],
        read: &[],
    };
    let write = Write {
        op: "c",
        id,
        expected: "",
    };
    commit_txn(conn, ds, txn, &family, &[write]).await
}

/// Family locks use the one-`bigint` advisory form (`objsubid = 1`), which
/// can never meet a two-key `(class, key)` lock such as the sequencer's or a
/// blob's (audit `pg/advisory-key-space`); the dataset lock is the two-key
/// form of class `dataset_lock_class()`. A commit shares the dataset; this
/// one holds the family it names in `p_lock_bases` alone.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn family_locks_use_the_single_key_form(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN").execute(&mut *conn).await.unwrap();
    commit(&mut conn, ds, "tx1", "a").await.unwrap();
    let locks: Vec<(i16, Option<i64>, String)> = sqlx::query_as(
        "SELECT objsubid, CASE objsubid WHEN 2 THEN classid::bigint END, mode
           FROM pg_locks
          WHERE locktype = 'advisory' AND pid = pg_backend_pid()
          ORDER BY objsubid",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let (alone, shared) = ("ExclusiveLock".to_owned(), "ShareLock".to_owned());
    assert_eq!(locks, [(1, None, alone), (2, Some(1), shared)]);
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
}

/// The tables a commit writes hold no foreign key to `datasets` (each
/// would lock the one dataset row per insert: a `MultiXact` per concurrent
/// commit, audit `pg/fk-dataset-multixact`), and `txn_index.doc_ids` has no
/// index until a reader needs one (`pg/gin-doc-ids-unread`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn write_path_tables_have_no_dataset_foreign_key(pool: PgPool) {
    let fks: Vec<String> = sqlx::query_scalar(
        "SELECT conrelid::regclass::text FROM pg_constraint
         WHERE contype = 'f' AND confrelid = 'public.datasets'::regclass
           AND conrelid::regclass::text IN
               ('documents', 'txn_index', 'txn_pending', 'txn_seq', 'txn_log', 'txn_log_default')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(fks, Vec::<String>::new());
    let gin: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.txn_index_doc')::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(gin, None);
}

/// Every PL/pgSQL function of the write path pins its `search_path`, so a
/// caller's schema cannot shadow what it reads (0008). A later `CREATE OR
/// REPLACE` resets the pin unless it states it again (review W13 S2).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn write_functions_pin_their_search_path(pool: PgPool) {
    let unpinned: Vec<String> = sqlx::query_scalar(
        "SELECT p.proname::text FROM pg_proc p
           JOIN pg_namespace n ON n.oid = p.pronamespace
           JOIN pg_language l ON l.oid = p.prolang
          WHERE n.nspname = 'liberty_write' AND l.lanname = 'plpgsql'
            AND NOT EXISTS (SELECT 1 FROM unnest(p.proconfig) c
                             WHERE c LIKE 'search_path=%')
          ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(unpinned, Vec::<String>::new());
}

/// Without the foreign keys the purge deletes a dataset's rows itself: a
/// dataset row cannot go while it has any, a live dataset is not purged,
/// and a tombstoned one is purged in bounded calls until nothing is left.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_leaves_no_orphans(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    commit(&mut conn, ds, "tx1", "a").await.unwrap();
    sqlx::query("SELECT * FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .execute(&mut *conn)
        .await
        .unwrap();
    commit(&mut conn, ds, "tx2", "b").await.unwrap();
    let delete = sqlx::query("DELETE FROM datasets WHERE dataset_id = $1").bind(ds);
    assert_eq!(sqlstate(delete.execute(&mut *conn).await), "23503");
    assert_eq!(sqlstate(purge(&mut conn, ds).await), "55000");
    sqlx::query("UPDATE datasets SET deleted_at = now() WHERE dataset_id = $1")
        .bind(ds)
        .execute(&mut *conn)
        .await
        .unwrap();
    let mut calls = Vec::new();
    loop {
        let deleted = purge(&mut conn, ds).await.unwrap();
        calls.push(deleted);
        if deleted == 0 {
            break;
        }
    }
    // 2 documents, 2 index rows, 2 log rows, 1 seq, 1 `txn_docs` and 1
    // pending row, at most one of each per call.
    assert_eq!(calls, [6, 3, 0]);
    sqlx::query("DELETE FROM datasets WHERE dataset_id = $1")
        .bind(ds)
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// One purge call of at most one row per table.
async fn purge(conn: &mut PgConnection, ds: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT liberty_write.purge_dataset_rows($1, 1)")
        .bind(ds)
        .fetch_one(conn)
        .await
}

/// H1: a commit to a dataset that does not exist, or is tombstoned, is
/// refused (OL004) and writes nothing.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_commit_needs_a_live_dataset(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        sqlstate(commit(&mut conn, ds + 1, "tx1", "a").await),
        "OL004"
    );
    sqlx::query("UPDATE datasets SET deleted_at = now() WHERE dataset_id = $1")
        .bind(ds)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(sqlstate(commit(&mut conn, ds, "tx1", "a").await), "OL004");
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM txn_index")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(written, 0);
}

/// M1: every column the write path stores as text compresses with lz4, on
/// the log's parent table and on each of its partitions.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_and_body_columns_compress_with_lz4(pool: PgPool) {
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT a.attrelid::regclass::text, a.attname::text, a.attcompression::text
           FROM pg_attribute a
          WHERE (a.attrelid = 'public.documents'::regclass AND a.attname = 'body')
             OR ((a.attrelid = 'public.txn_log'::regclass
                  OR a.attrelid IN (SELECT inhrelid FROM pg_inherits
                                     WHERE inhparent = 'public.txn_log'::regclass))
                 AND a.attname IN ('mutations', 'effects'))
          ORDER BY 1, 2",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let lz4 = |table: &str, column: &str| (table.to_owned(), column.to_owned(), "l".to_owned());
    assert_eq!(
        columns,
        [
            lz4("documents", "body"),
            lz4("txn_log", "effects"),
            lz4("txn_log", "mutations"),
            lz4("txn_log_default", "effects"),
            lz4("txn_log_default", "mutations"),
        ]
    );
}

/// The sequencer's chain assertion: a batch whose transaction names a
/// previous revision still pending behind it stamps nothing (OL900).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_predecessor_pending_behind_the_batch_is_ol900(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    commit(&mut conn, ds, "tx1", "a").await.unwrap();
    commit(&mut conn, ds, "tx2", "b").await.unwrap();
    // tx1 claims tx2 (committed after it) as a predecessor.
    sqlx::query(
        "UPDATE txn_index SET prev_revs = '{tx2}' WHERE dataset_id = $1 AND txn_id = 'tx1'",
    )
    .bind(ds)
    .execute(&mut *conn)
    .await
    .unwrap();
    let cycle = |limit: i32| {
        sqlx::query("SELECT * FROM liberty_write.sequence($1, $2)")
            .bind(ds)
            .bind(limit)
    };
    assert_eq!(sqlstate(cycle(10).execute(&mut *conn).await), "OL900");
    // Equal hints exercise the transaction-id tiebreaker at the cut.
    // The bad edge must be caught both beyond and inside the batch.
    sqlx::query("UPDATE public.txn_pending SET hint_lsn = '0/1' WHERE dataset_id = $1")
        .bind(ds)
        .execute(&mut *conn)
        .await
        .unwrap();
    for limit in [1, 10] {
        assert_eq!(sqlstate(cycle(limit).execute(&mut *conn).await), "OL900");
    }
    let stamped: i64 = sqlx::query_scalar("SELECT count(*) FROM txn_seq WHERE dataset_id = $1")
        .bind(ds)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(stamped, 0);
}

/// Count index entries visited, including entries pinned by an older
/// snapshot. Exercise the ordered index path independently of heap scan
/// costing. A second walk over the pinned prefix would double the count.
/// This reader read the queue itself, so it holds a lock no reclaim may
/// take (as `pg_dump` does): the walk stays, once. A reader of other
/// tables does not stop the reclaim (`queue::reclaim`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sequencing_walks_a_pinned_queue_prefix_only_once(pool: PgPool) {
    const PINNED: i32 = 8192;
    let ds = dataset(&pool).await;
    sqlx::query(
        "INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT $1, '0/1'::pg_lsn + n::numeric, 'old-' || n::text FROM generate_series(1, $2) n",
    )
    .bind(ds)
    .bind(PINNED)
    .execute(&pool)
    .await
    .unwrap();
    let mut reader = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; SELECT 1 FROM public.txn_pending LIMIT 1",
    )
    .execute(&mut *reader)
    .await
    .unwrap();
    sqlx::raw_sql("DELETE FROM public.txn_pending")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("VACUUM (ANALYZE) public.txn_pending")
        .execute(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    commit(&mut conn, ds, "new", "a").await.unwrap();
    let mut cycle = conn.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL enable_seqscan = off")
        .execute(&mut *cycle)
        .await
        .unwrap();
    let stamped: i64 = sqlx::query_scalar("SELECT stamped FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .fetch_one(&mut *cycle)
        .await
        .unwrap();
    let reads = queue_index_reads(&mut cycle).await;
    cycle.commit().await.unwrap();
    reader.rollback().await.unwrap();
    assert_eq!(stamped, 1);
    let pinned = i64::from(PINNED);
    assert!((pinned..2 * pinned).contains(&reads), "{reads} index reads");
}
