//! The outcome of a commit whose connection failed while its statement
//! still ran on the backend (review S2). The slow commit is a test
//! wrapper: `pg_sleep`, then the `txn_index` row `commit_txn` writes.

use std::time::Duration;

use liberty_testkit::{CapturedEvent, TraceCapture};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;
use tracing_subscriber::layer::SubscriberExt as _;

use super::fixture::lake;
use crate::write::CommitPool;
use crate::write::commit::outcome::{Backend, Outcome, Unsettled, settle};
use crate::write::commit::writer::report_unsettled;

const WAIT: Duration = Duration::from_secs(5);

/// Starts the wrapper on its own connection as transaction `txn` at `at`
/// and returns its backend once the statement runs.
async fn slow_commit(
    pool: &CommitPool,
    ds: i32,
    txn: &'static str,
    at: OffsetDateTime,
) -> (Backend, tokio::task::JoinHandle<Result<(), sqlx::Error>>) {
    let (mut conn, backend) = pool.acquire().await.unwrap().detach();
    let task = tokio::spawn(async move {
        sqlx::query(
            "WITH slept AS (SELECT pg_sleep(1))
             INSERT INTO public.txn_index
                 (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
             SELECT $1, $2, $3, pg_current_wal_insert_lsn(), '{}', '{}' FROM slept",
        )
        .bind(ds)
        .bind(txn)
        .bind(at)
        .execute(&mut conn)
        .await
        .map(drop)
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    (backend, task)
}

async fn committed(pool: &CommitPool, ds: i32, txn: &str) -> bool {
    pool.run(async |conn| {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM txn_index WHERE dataset_id = $1 AND txn_id = $2)",
        )
        .bind(ds)
        .bind(txn)
        .fetch_one(conn)
        .await
    })
    .await
    .unwrap()
}

/// The backend still runs the statement when the connection is lost: the
/// answer must hold after the statement would have finished.
#[sqlx::test]
async fn a_commit_still_running_is_stopped_before_it_is_called_not_committed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (_store, writer, ds) = lake(pool, &connect).await;
    let at = OffsetDateTime::now_utc();
    let (backend, task) = slow_commit(&writer.write_pool, ds.id, "t1", at).await;
    let txn = "t1".parse().unwrap();
    let outcome = settle(&writer.write_pool, backend, ds.id, &txn, at, WAIT)
        .await
        .unwrap();
    assert!(task.await.unwrap().is_err(), "the backend was terminated");
    assert_eq!(outcome, Outcome::NotCommitted);
    assert!(!committed(&writer.write_pool, ds.id, "t1").await);
}

/// A statement that finished before the settling is this commit's when
/// its `committed_at` is the plan's, another request's otherwise.
#[sqlx::test]
async fn a_finished_commit_is_told_apart_from_another_requests(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (_store, writer, ds) = lake(pool, &connect).await;
    let at = OffsetDateTime::now_utc();
    let (backend, task) = slow_commit(&writer.write_pool, ds.id, "t1", at).await;
    task.await.unwrap().unwrap();
    let txn = "t1".parse().unwrap();
    let mine = settle(&writer.write_pool, backend, ds.id, &txn, at, WAIT);
    assert_eq!(mine.await.unwrap(), Outcome::Committed);
    let later = at + Duration::from_millis(1);
    let theirs = settle(&writer.write_pool, backend, ds.id, &txn, later, WAIT);
    assert_eq!(theirs.await.unwrap(), Outcome::TakenByAnother);
}

/// Settlement keeps the database diagnostic for the caller. PostgreSQL may
/// quote private values, so the event carries only its SQLSTATE.
#[sqlx::test(migrations = false)]
async fn settlement_reports_the_sqlstate_without_quoted_values(pool: PgPool) {
    const PRIVATE: &str = "private-settlement-value";
    let error = sqlx::query("SELECT $1::text::integer")
        .bind(PRIVATE)
        .execute(&pool)
        .await
        .unwrap_err();
    let failure = Unsettled::Database(error);
    assert!(failure.to_string().contains(PRIVATE));

    let event = reported(&failure);
    assert!(!format!("{event:?}").contains(PRIVATE));
    assert_eq!(event.fields["error.type"], "22P02");
}

#[test]
fn settlement_keeps_the_backend_timeout_diagnostic() {
    let failure = Unsettled::BackendAlive {
        pid: 17,
        wait: WAIT,
    };
    assert_eq!(reported(&failure).fields["unsettled"], failure.to_string());
}

fn reported(failure: &Unsettled) -> CapturedEvent {
    let traces = TraceCapture::default();
    let subscriber = tracing_subscriber::registry().with(traces.clone());
    tracing::subscriber::with_default(subscriber, || report_unsettled(23, failure));
    let mut events = traces.events();
    assert_eq!(events.len(), 1);
    let event = events.pop().unwrap();
    assert_eq!(event.fields["dataset"], "23");
    assert_eq!(event.fields["message"], "commit outcome unknown");
    event
}

#[sqlx::test]
async fn cached_backend_reused_across_commits_and_refreshed_on_drop(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (_store, writer, _ds) = lake(pool, &connect).await;
    let first = writer.connect().await.unwrap();
    let first_backend = first.backend();
    first.keep();

    let second = writer.connect().await.unwrap();
    assert_eq!(second.backend(), first_backend);
    // Drop without `keep()` simulates error/cancellation: connection is closed
    // and never reused, so the next acquire fetches a brand-new backend.
    drop(second);

    let third = writer.connect().await.unwrap();
    assert_ne!(third.backend(), first_backend);
    third.keep();
}

#[sqlx::test]
async fn locked_tx_recovers_from_killed_idle_connection(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::fixture::request;
    use crate::write::commit::locked_tx::{OnLockTimeout, TxEnd};

    let (store, writer, ds) = lake(pool, &connect).await;
    // Put a warm connection in the idle stack, then terminate its backend from
    // another pool so the idle socket is dead when `run_locked_tx` acquires it.
    let mut conn = writer.connect().await.unwrap();
    let victim = conn.backend();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    conn.keep();
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(store.pool.raw())
        .await
        .unwrap();
    assert!(terminated);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let end = writer
        .run_locked_tx(&ds, OnLockTimeout::Conflict, async |tx| {
            writer
                .plan_request_locked(
                    tx,
                    &ds,
                    request("t-recover", r#"[{"create":{"_id":"r1","_type":"post"}}]"#),
                )
                .await
        })
        .await
        .unwrap();
    assert!(matches!(end, TxEnd::Committed(_)));
    let next = writer.connect().await.unwrap();
    assert_ne!(next.backend(), victim);
    next.keep();
}

#[sqlx::test]
async fn locked_tx_reuses_warm_connection_and_keeps_on_done(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::write::commit::locked_tx::{OnLockTimeout, TxEnd, TxStep};

    let (_store, writer, ds) = lake(pool, &connect).await;
    let warm = writer.connect().await.unwrap();
    let warm_backend = warm.backend();
    warm.keep();

    let end = writer
        .run_locked_tx(&ds, OnLockTimeout::Conflict, async |_tx| {
            Ok(TxStep::<_, ()>::Done(42))
        })
        .await
        .unwrap();
    assert!(matches!(end, TxEnd::Done(42)));

    let after = writer.connect().await.unwrap();
    assert_eq!(after.backend(), warm_backend);
    after.keep();
}

#[sqlx::test]
async fn locked_tx_discards_connection_when_rollback_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::write::commit::locked_tx::{OnLockTimeout, TxEnd, TxStep};

    let (store, writer, ds) = lake(pool, &connect).await;
    let warm = writer.connect().await.unwrap();
    let victim = warm.backend();
    warm.keep();

    let end = writer
        .run_locked_tx(&ds, OnLockTimeout::Conflict, async |tx| {
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(tx)
                .await
                .unwrap();
            let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
                .bind(pid)
                .fetch_one(store.pool.raw())
                .await
                .unwrap();
            assert!(terminated);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(TxStep::<_, ()>::Done(99))
        })
        .await
        .unwrap();
    assert!(matches!(end, TxEnd::Done(99)));

    let after = writer.connect().await.unwrap();
    assert_ne!(after.backend(), victim);
    after.keep();
}
