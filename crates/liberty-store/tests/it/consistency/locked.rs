//! Faults of the locked attempt (`write::commit::locked`), the one commit
//! that holds its locks across round trips: its backend terminated inside
//! `commit_txn`, its lock step timed out, its caller gone mid-attempt. A
//! store with `commit_retries` 0 makes every action's only attempt the
//! locked one. Human review: transactions and concurrency.

use std::time::Duration;

use liberty_store::{ActionBatch, CommitBody, CommitError, CommitMode, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

use super::check::{Answer, Op, check};
use crate::commit::actions::flow::publish;
use crate::commit::fixture::{Lake, request};
use crate::fixture;
use crate::gate::{Gate, Lock, terminate};

/// A lake whose actions are pessimistic from the first attempt, and the
/// history's first answer: `drafts.a` created as `t0`.
async fn pessimistic(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    lock_timeout: Duration,
) -> (Lake, Op) {
    let mut options: StoreOptions = fixture::OPTIONS;
    options.write.commit_retries = 0;
    options.write.commit_lock_timeout = lock_timeout;
    let lake = Lake::with_options(pool, connect, &options).await;
    let setup = lake
        .commit("t0", r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#)
        .await;
    (lake, Op::of("t0".to_owned(), None, setup))
}

/// Advisory locks anyone holds or waits for in this database.
async fn advisory_locks(db: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks
          WHERE locktype = 'advisory'
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// The backend is terminated inside the locked `commit_txn`, before its
/// stamping row: the transaction never committed, so the store settles
/// it as not committed and, with no re-plan on this path, answers
/// conflict. Nothing is logged, no lock is left.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_locked_attempt_terminated_inside_its_commit_answers_conflict(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (lake, setup) = pessimistic(pool, &connect, Duration::from_secs(2)).await;
    let gate = Gate::hold(&connect, &lake.db, "txn_pending").await;
    let acting = lake.act("p1", vec![publish("a", None)]);
    let waiting = Gate::waiter(&lake.db, Lock::Gate, || false);
    let (result, writer) = tokio::join!(acting, async {
        let writer = waiting.await.expect("the action reached the gate");
        Gate::disarm(&lake.db).await;
        terminate(&lake.db, writer).await;
        writer
    });
    gate.open().await;
    assert!(
        matches!(result, Err(CommitError::Conflict)),
        "{result:?} (writer {writer})"
    );
    let history = [setup, Op::of("p1".to_owned(), None, result)];
    assert_eq!(check(&lake, &history).await, 1);
    assert_eq!(advisory_locks(&lake.db).await, 0);
    assert!(lake.body("drafts.a").await.is_some());
}

/// Another session holds the family lock: the locked attempt's lock step
/// times out (`lock_timeout`), and the action answers conflict, typed,
/// with nothing written.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_locked_attempt_whose_lock_step_times_out_answers_conflict(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (lake, setup) = pessimistic(pool, &connect, Duration::from_millis(100)).await;
    let mut holder = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(liberty_write.family_lock_key($1, 'a'))")
        .bind(lake.ds.id)
        .execute(&mut holder)
        .await
        .unwrap();
    let result = lake.act("p1", vec![publish("a", None)]).await;
    assert!(matches!(result, Err(CommitError::Conflict)), "{result:?}");
    holder.close().await.unwrap();
    let history = [setup, Op::of("p1".to_owned(), None, result)];
    assert_eq!(check(&lake, &history).await, 1);
    assert_eq!(advisory_locks(&lake.db).await, 0);
}

/// The caller goes away while the locked attempt waits inside
/// `commit_txn`: the attempt runs on its own task, commits, is sequenced,
/// and leaves no lock behind.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_locked_attempt_whose_caller_went_away_commits_and_is_sequenced(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (lake, setup) = pessimistic(pool, &connect, Duration::from_secs(2)).await;
    let gate = Gate::hold(&connect, &lake.db, "txn_pending").await;
    let (store, ds) = (lake.store.clone(), lake.ds.clone());
    let caller = tokio::spawn(async move {
        let mut request = request("p1", "[]", CommitMode::Commit);
        request.body = CommitBody::Actions(ActionBatch::new(vec![publish("a", None)]));
        store.commit(&ds, request).await
    });
    Gate::waiter(&lake.db, Lock::Gate, || caller.is_finished())
        .await
        .expect("the action reached the gate");
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    Gate::disarm(&lake.db).await;
    gate.open().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while lake.rows("txn_seq", "p1").await == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "p1 was never sequenced"
        );
        tokio::task::yield_now().await;
    }
    let committed = Op {
        txn: "p1".to_owned(),
        if_revision: None,
        answer: Answer::Acked,
    };
    assert_eq!(check(&lake, &[setup, committed]).await, 2);
    assert_eq!(advisory_locks(&lake.db).await, 0);
    assert_eq!(lake.body("drafts.a").await, None);
}
