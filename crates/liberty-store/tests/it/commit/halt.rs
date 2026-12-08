//! A dataset whose stamping halted on a chain violation (`OL900`), and the
//! purge that must never cause one (review S5). Human review: concurrency.

use std::time::{Duration, Instant};

use liberty_store::CommitError;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::Lake;

const CREATE: &str = r#"[{"create":{"_id":"a","_type":"t"}}]"#;

/// Two pending transactions stamped out of chain order: `y` revises `x`
/// but is ahead of it in hint order, so a cycle raises `OL900`.
async fn break_the_chain(lake: &Lake) {
    let txns = "INSERT INTO txn_index
                    (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
                VALUES ($1, 'x', now(), '0/2', '{a}', '{\"\"}'),
                       ($1, 'y', now(), '0/1', '{a}', '{x}')";
    let pending = "INSERT INTO txn_pending (dataset_id, hint_lsn, txn_id)
                   VALUES ($1, '0/1', 'y'), ($1, '0/2', 'x')";
    for sql in [txns, pending] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .execute(&lake.db)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_chain_violation_halts_the_dataset_and_refuses_its_commits(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    break_the_chain(&lake).await;
    lake.commit("t1", CREATE).await.unwrap();
    let start = Instant::now();
    while lake.store.halted_datasets() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "never halted");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let patch = r#"[{"patch":{"id":"a","set":{"n":1}}}]"#;
    let refused = lake.commit("t2", patch).await;
    assert!(
        matches!(refused, Err(CommitError::SequencingHalted)),
        "{refused:?}"
    );
}

/// The purge deletes pending rows; under a sequencer cycle that already
/// read them, the cycle's row-count assertion would fire. So the purge
/// waits for the sequencer's lock.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_purge_waits_for_a_running_sequencer_cycle(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", CREATE).await.unwrap();
    lake.sequenced().await;
    sqlx::query("UPDATE datasets SET deleted_at = now() WHERE dataset_id = $1")
        .bind(lake.ds.id)
        .execute(&lake.db)
        .await
        .unwrap();
    let mut cycle = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("BEGIN").execute(&mut cycle).await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(liberty_write.seq_lock_class(), $1)")
        .bind(lake.ds.id)
        .execute(&mut cycle)
        .await
        .unwrap();
    let db = lake.db.clone();
    let ds = lake.ds.id;
    let purge = tokio::spawn(async move {
        sqlx::query_scalar::<_, i64>("SELECT liberty_write.purge_dataset_rows($1, 100)")
            .bind(ds)
            .fetch_one(&db)
            .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !purge.is_finished(),
        "the purge ran under a sequencer cycle"
    );
    sqlx::query("COMMIT").execute(&mut cycle).await.unwrap();
    assert!(purge.await.unwrap().unwrap() > 0);
}
