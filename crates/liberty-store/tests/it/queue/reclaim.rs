//! `liberty_write.reclaim_pending`: it empties a drained slot whatever
//! snapshot is open, and it never empties one a writer is using or that
//! still holds a queued row, even when it dies before it commits.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

use super::support::{
    Reclaimed, drain, move_pending, queue_index_reads, reclaim, reclaimable_slot, slot_size,
};
use crate::commit::fixture::Lake;
use crate::gate::{Gate, Lock, terminate};
use crate::write::call::{Family, Write, commit_txn};
use crate::write::layout::dataset;

/// Commits a created document `id` as transaction `txn`.
async fn commit(conn: &mut PgConnection, ds: i32, txn: &str, id: &str) {
    let family = Family {
        bases: &[id],
        read: &[],
    };
    let write = Write {
        op: "c",
        id,
        expected: "",
    };
    commit_txn(conn, ds, txn, &family, &[write]).await.unwrap();
}

/// Queues `n` keys of `ds` in `slot`, then deletes them: rows a snapshot
/// may still see, as the sequencer leaves them.
async fn dead_rows(db: &PgPool, ds: i32, slot: Option<i16>, n: i32) {
    sqlx::query(
        "INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id, slot)
         SELECT $1, '0/1'::pg_lsn + k::numeric, 'old-' || k::text,
                coalesce($3, liberty_write.pending_slot_at(clock_timestamp()))
           FROM generate_series(1, $2) k",
    )
    .bind(ds)
    .bind(n)
    .bind(slot)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("DELETE FROM public.txn_pending WHERE dataset_id = $1")
        .bind(ds)
        .execute(db)
        .await
        .unwrap();
}

async fn stamped(db: &PgPool, ds: i32) -> Vec<String> {
    sqlx::query_scalar("SELECT txn_id FROM public.txn_seq WHERE dataset_id = $1 ORDER BY seq")
        .bind(ds)
        .fetch_all(db)
        .await
        .unwrap()
}

/// B10 in small: a backup-like reader pins a snapshot (it reads
/// `documents` only) while 8,192 deleted keys sit in a drained slot. The
/// reclaim empties that slot anyway, and the next cycle reads no index
/// entry of it (before 0122 the cycle walked every retained key).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_reclaimed_slot_costs_the_next_cycle_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const RETAINED: i32 = 8192;
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    let slot = reclaimable_slot(&pool).await;
    let mut reader = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; SELECT 1 FROM public.documents LIMIT 1",
    )
    .execute(&mut *reader)
    .await
    .unwrap();
    dead_rows(&pool, ds, Some(slot), RETAINED).await;
    sqlx::raw_sql("VACUUM (ANALYZE) public.txn_pending")
        .execute(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(1, 0, 0));
    commit(&mut conn, ds, "new", "a").await;
    // A backend's index counters include work it has not flushed yet: the
    // cycle gets a connection of its own.
    let mut fresh = PgConnection::connect_with(&connect).await.unwrap();
    let mut cycle = fresh.begin().await.unwrap();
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
    assert!(reads < 16, "{reads} index reads with {RETAINED} retained");
}

/// The current and the previous period's slots are never emptied: a
/// writer may be routing a row there.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn reclaim_leaves_the_slots_writers_use(pool: PgPool) {
    let ds = dataset(&pool).await;
    dead_rows(&pool, ds, None, 10).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(0, 0, 0));
}

/// A slot that still holds a queued row is kept until the row is stamped.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn reclaim_keeps_a_slot_with_a_queued_row(pool: PgPool) {
    let ds = dataset(&pool).await;
    let slot = reclaimable_slot(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    commit(&mut conn, ds, "queued", "a").await;
    move_pending(&pool, ds, slot).await;
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(0, 0, 1));
    drain(&mut conn, ds, 10).await;
    assert_eq!(stamped(&pool, ds).await, ["queued"]);
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(1, 0, 0));
}

/// A writer whose row in the slot is not committed yet holds the slot:
/// the reclaim does not wait for it, and then finds its row.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn reclaim_skips_a_slot_with_a_write_in_flight(pool: PgPool) {
    let ds = dataset(&pool).await;
    let slot = reclaimable_slot(&pool).await;
    let mut writer = pool.begin().await.unwrap();
    commit(&mut writer, ds, "w", "a").await;
    sqlx::query("UPDATE public.txn_pending SET slot = $1 WHERE txn_id = 'w'")
        .bind(slot)
        .execute(&mut *writer)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(0, 1, 0));
    writer.commit().await.unwrap();
    assert_eq!(reclaim(&mut conn).await, Reclaimed::new(0, 0, 1));
    drain(&mut conn, ds, 10).await;
    assert_eq!(stamped(&pool, ds).await, ["w"]);
}

/// A writer waiting on a reclaim's lock keeps its row whether the reclaim
/// commits or its backend dies first (the crash between the lock and the
/// commit): the truncate is transactional, and the row is written after it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_writer_behind_a_reclaim_keeps_its_row(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pool = pool.connect_with(connect.clone()).await.unwrap();
    let ds = dataset(&pool).await;
    for (txn, id, dies) in [("late1", "a", true), ("late2", "b", false)] {
        let slot = reclaimable_slot(&pool).await;
        dead_rows(&pool, ds, Some(slot), 100).await;
        let mut reclaimer = PgConnection::connect_with(&connect).await.unwrap();
        sqlx::raw_sql("BEGIN")
            .execute(&mut reclaimer)
            .await
            .unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut reclaimer)
            .await
            .unwrap();
        // The first round's drained slot may be emptied too.
        let done = reclaim(&mut reclaimer).await;
        assert!(
            done.truncated >= 1 && done.busy + done.occupied == 0,
            "{done:?}"
        );
        let mut writer = PgConnection::connect_with(&connect).await.unwrap();
        let task = tokio::spawn(async move {
            let mut tx = writer.begin().await.unwrap();
            commit(&mut tx, ds, txn, id).await;
            sqlx::query("UPDATE public.txn_pending SET slot = $1 WHERE txn_id = $2")
                .bind(slot)
                .bind(txn)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        });
        let waiter = Gate::waiter(&pool, Lock::HeldBy(pid), || task.is_finished()).await;
        assert!(waiter.is_some(), "the writer did not wait on the reclaim");
        if dies {
            terminate(&pool, pid).await;
        } else {
            sqlx::raw_sql("COMMIT")
                .execute(&mut reclaimer)
                .await
                .unwrap();
        }
        task.await.unwrap();
        assert!(slot_size(&pool, slot).await > 0, "{txn}'s slot was emptied");
        let mut conn = pool.acquire().await.unwrap();
        drain(&mut conn, ds, 10).await;
        assert_eq!(
            stamped(&pool, ds).await.last().map(String::as_str),
            Some(txn)
        );
    }
    assert_eq!(stamped(&pool, ds).await, ["late1", "late2"]);
}

/// One pass of the store's sweeper empties a drained slot (the server's
/// periodic runner drives the passes).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_sweeper_empties_drained_slots(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let slot = reclaimable_slot(&lake.db).await;
    dead_rows(&lake.db, lake.ds.id, Some(slot), 100).await;
    lake.store.sequencer_sweeper().sweep().await.unwrap();
    assert_eq!(slot_size(&lake.db, slot).await, 0);
}
