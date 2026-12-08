//! What the queue tests share: the reclaim's outcome, a slot it may
//! empty, the queue's index reads, and a drain.

use sqlx::{PgConnection, PgPool};

/// What one `liberty_write.reclaim_pending()` call did.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct Reclaimed {
    pub(crate) truncated: i32,
    pub(crate) busy: i32,
    pub(crate) occupied: i32,
}

impl Reclaimed {
    pub(crate) const fn new(truncated: i32, busy: i32, occupied: i32) -> Self {
        Self {
            truncated,
            busy,
            occupied,
        }
    }
}

/// Calls the reclaim on `conn` (outside any explicit transaction it
/// commits on its own).
pub(crate) async fn reclaim(conn: &mut PgConnection) -> Reclaimed {
    sqlx::query_as("SELECT * FROM liberty_write.reclaim_pending()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// A slot `reclaim_pending` may empty now and for the next period too:
/// two periods ahead of the current one.
pub(crate) async fn reclaimable_slot(db: &PgPool) -> i16 {
    sqlx::query_scalar(
        "SELECT ((liberty_write.pending_slot_at(clock_timestamp()) + 2)
                 % liberty_write.pending_ring())::smallint",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Index entries this transaction read from the queue's partitions.
pub(crate) async fn queue_index_reads(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar(
        "SELECT sum(pg_stat_get_xact_tuples_returned(relid))::bigint
           FROM pg_partition_tree('public.txn_pending_pkey') WHERE isleaf",
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// Scans this transaction started on the queue's partitions and their
/// indexes.
pub(crate) async fn queue_scans(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar(
        "SELECT sum(pg_stat_get_xact_numscans(t.relid))::bigint
           FROM (SELECT relid FROM pg_partition_tree('public.txn_pending')
                 UNION ALL
                 SELECT relid FROM pg_partition_tree('public.txn_pending_pkey')) t",
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

/// Bytes of the partition holding `slot`.
pub(crate) async fn slot_size(db: &PgPool, slot: i16) -> i64 {
    sqlx::query_scalar("SELECT pg_relation_size(liberty_write.pending_partition($1)::regclass)")
        .bind(i32::from(slot))
        .fetch_one(db)
        .await
        .unwrap()
}

/// Moves every pending row of `ds` into `slot` (a row moves between
/// partitions like any update of the partition key).
pub(crate) async fn move_pending(db: &PgPool, ds: i32, slot: i16) {
    sqlx::query("UPDATE public.txn_pending SET slot = $2 WHERE dataset_id = $1")
        .bind(ds)
        .bind(slot)
        .execute(db)
        .await
        .unwrap();
}

/// Runs `sequence(ds, limit)` until it stamps less than `limit`.
pub(crate) async fn drain(conn: &mut PgConnection, ds: i32, limit: i32) {
    loop {
        let stamped: i64 = sqlx::query_scalar("SELECT stamped FROM liberty_write.sequence($1, $2)")
            .bind(ds)
            .bind(limit)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        if stamped < i64::from(limit) {
            return;
        }
    }
}
