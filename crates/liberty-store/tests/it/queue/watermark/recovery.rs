//! Contiguous-prefix invariant, sweeper recovery after a sequencer crash,
//! and stale `postmaster_start` cleanup after a clean server restart.

use std::time::Duration;

use liberty_store::Seq;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{commit_and_stamp_async, pause_sequencer};
use crate::commit::fixture::{Lake, txn};

/// The durable ceiling is always a contiguous prefix: a flushed earlier
/// range is visible while a later range is unflushed, and an unflushed
/// earlier range hides later ranges too (no gaps).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn durable_ceiling_is_a_contiguous_prefix_without_gaps(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let ds = lake.ds.id;
    let holder = pause_sequencer(&lake.db, ds).await;
    for (id, muts) in [
        ("t1", r#"[{"create":{"_id":"d1","_type":"post","v":1}}]"#),
        ("t2", r#"[{"patch":{"id":"d1","set":{"v":2}}}]"#),
        ("t3", r#"[{"patch":{"id":"d1","set":{"v":3}}}]"#),
    ] {
        commit_and_stamp_async(&lake, holder, id, muts).await;
    }
    sqlx::query("SELECT pg_logical_emit_message(false, 'liberty.flush', '', true)")
        .execute(&lake.db)
        .await
        .unwrap();

    // Case A: seq 1 flushed, seq 2 future LSN, seq 3 NULL -> ceiling = 1.
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET commit_lsn = CASE hi_seq
              WHEN 1 THEN pg_current_wal_flush_lsn()
              WHEN 2 THEN pg_current_wal_insert_lsn() + 100000000
              ELSE NULL END
          WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    let seen: Vec<Seq> = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(seen, [Seq::from(1)]);

    // Case B: seq 1 NULL (unflushed), seq 2 & 3 flushed -> ceiling = 0 (no gap!).
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET commit_lsn = CASE hi_seq WHEN 1 THEN NULL ELSE pg_current_wal_flush_lsn() END
          WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    assert!(
        lake.store
            .log_since(&lake.ds, Seq::ORIGIN, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::ORIGIN);
}

/// If a sequencer node dies after `sequence_led` commits and before
/// `publish_sequenced` runs, the sweeper assigns the post-commit LSN,
/// flushes WAL, clears the guard row, and wakes listeners.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sweeper_recovers_unpublished_async_stamps_and_wakes_listeners(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let ds = lake.ds.id;
    let holder = pause_sequencer(&lake.db, ds).await;
    commit_and_stamp_async(
        &lake,
        holder,
        "t1",
        r#"[{"create":{"_id":"d1","_type":"post","v":1}}]"#,
    )
    .await;
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::ORIGIN);

    // A brand-new guard row (< sweeper_age) is left for its active sequencer.
    // Pin `created_at` ahead of the clock so load never ages it past 200 ms.
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET created_at = clock_timestamp() + interval '1 hour'
          WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    lake.store.sequencer_sweeper().sweep().await.unwrap();
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::ORIGIN);

    // Once older than `sweeper_age`, the sweeper publishes, flushes, and wakes.
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET created_at = clock_timestamp() - interval '1 second'
          WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    let mut wakes = lake.store.log_wakes().await.unwrap();
    lake.store.sequencer_sweeper().sweep().await.unwrap();

    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::from(1));
    let entries = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 10)
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].txn, txn("t1"));
    let wake = tokio::time::timeout(Duration::from_secs(2), wakes.next())
        .await
        .expect("sweeper sent wake")
        .unwrap();
    assert_eq!(wake, liberty_store::LogWake::Dataset(ds));
}

/// A guard row left over from an earlier postmaster start (clean restart
/// mid-publish) does not hide stamps and is pruned on the next publish.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stale_postmaster_start_guard_does_not_block_readers(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let ds = lake.ds.id;
    let holder = pause_sequencer(&lake.db, ds).await;
    commit_and_stamp_async(
        &lake,
        holder,
        "t1",
        r#"[{"create":{"_id":"d1","_type":"post","v":1}}]"#,
    )
    .await;
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET postmaster_start = pg_postmaster_start_time() - interval '1 hour'
          WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();

    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::from(1));
    let (newly_durable, unflushed): (bool, bool) = sqlx::query_as(
        "SELECT newly_durable, unflushed FROM liberty_write.publish_sequenced($1, false)",
    )
    .bind(ds)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!((newly_durable, unflushed), (true, false));
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = $1",
    )
    .bind(ds)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(left, 0);
}
