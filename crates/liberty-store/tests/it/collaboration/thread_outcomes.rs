//! What `Store::commit_collaboration_thread` answers, case by case: a
//! write that lands, a taken transaction id, a plan that aborts or fails
//! (nothing written), and a thread lock that times out. Human review:
//! transactions and concurrency.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use liberty_core::DatasetScope;
use liberty_store::{
    CollaborationStoreHandle, CommitError, CommitMode, CommitOutcome, DEFAULT_ORGANIZATION, Store,
    ThreadCommitError, ThreadCommitOutcome, ThreadPlan,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::store::{scope, store_and_pool};
use crate::commit::fixture::request;
use crate::gate::hold_dataset_lock;

type Answer = Result<ThreadCommitOutcome, ThreadCommitError<&'static str>>;

const ROOT: &str = r#"[{"create":{"_id":"root","_type":"sanity.comment"}}]"#;

async fn thread_store(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (Store, CollaborationStoreHandle, DatasetScope) {
    let (store, _raw) = store_and_pool(pool, connect).await;
    let handle = store
        .collaboration()
        .ensure(&DEFAULT_ORGANIZATION)
        .await
        .unwrap();
    (store, handle, scope("p1", "d1"))
}

/// Commits `mutations` as `txn` on the thread of `root`.
async fn write(
    (store, handle, scope): &(Store, CollaborationStoreHandle, DatasetScope),
    txn: &'static str,
    mutations: &'static str,
) -> Answer {
    store
        .commit_collaboration_thread(handle, scope, "root", false, move |_| {
            ThreadPlan::Commit(request(txn, mutations, CommitMode::Commit))
        })
        .await
}

async fn exists(lake: &(Store, CollaborationStoreHandle, DatasetScope), id: &str) -> bool {
    lake.0
        .collaboration()
        .get_comment(&lake.1, id)
        .await
        .unwrap()
        .is_some()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_thread_write_lands_once_and_its_transaction_id_is_then_taken(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = thread_store(pool, &connect).await;
    let answer = write(&lake, "t-root", ROOT).await;
    assert!(
        matches!(
            answer,
            Ok(ThreadCommitOutcome::Committed(CommitOutcome::Committed(_)))
        ),
        "{answer:?}"
    );
    assert!(exists(&lake, "root").await);
    let again = r#"[{"create":{"_id":"other","_type":"sanity.comment"}}]"#;
    let answer = write(&lake, "t-root", again).await;
    assert!(
        matches!(
            answer,
            Err(ThreadCommitError::Commit(CommitError::TransactionExists))
        ),
        "{answer:?}"
    );
    assert!(!exists(&lake, "other").await);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_aborted_or_failing_thread_plan_writes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = thread_store(pool, &connect).await;
    write(&lake, "t-root", ROOT).await.unwrap();
    let (store, handle, scope) = &lake;
    let aborted: Answer = store
        .commit_collaboration_thread(handle, scope, "root", false, |snapshot| {
            assert!(snapshot.target.is_some(), "the plan sees the locked root");
            ThreadPlan::Abort("refused")
        })
        .await;
    assert!(
        matches!(aborted, Err(ThreadCommitError::Aborted("refused"))),
        "{aborted:?}"
    );
    // The second create fails inside `commit_txn`'s transaction: the first
    // is rolled back with it.
    let both = r#"[{"create":{"_id":"new","_type":"sanity.comment"}},
                   {"create":{"_id":"root","_type":"sanity.comment"}}]"#;
    let failed = write(&lake, "t-both", both).await;
    assert!(
        matches!(
            failed,
            Err(ThreadCommitError::Commit(CommitError::Mutation(_)))
        ),
        "{failed:?}"
    );
    assert!(!exists(&lake, "new").await);
    let retried = write(
        &lake,
        "t-both",
        r#"[{"create":{"_id":"new","_type":"sanity.comment"}}]"#,
    )
    .await;
    assert!(retried.is_ok(), "the failed id stays free: {retried:?}");
}

/// The thread lock is taken before the plan names the transaction, so a
/// lock timeout cannot look its id up (C2) and answers conflict; the plan
/// never runs.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_thread_lock_timeout_answers_conflict_without_planning(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = thread_store(pool, &connect).await;
    write(&lake, "t-root", ROOT).await.unwrap();
    let holder = hold_dataset_lock(&connect, lake.1.id()).await;
    let planned = Arc::new(AtomicBool::new(false));
    let (store, handle, scope) = &lake;
    let start = Instant::now();
    for txn in ["t-new", "t-root"] {
        let planned = Arc::clone(&planned);
        let answer: Answer = store
            .commit_collaboration_thread(handle, scope, "root", false, move |_| {
                planned.store(true, Ordering::SeqCst);
                ThreadPlan::Commit(request(txn, ROOT, CommitMode::Commit))
            })
            .await;
        assert!(
            matches!(
                answer,
                Err(ThreadCommitError::Commit(CommitError::Conflict))
            ),
            "{txn}: {answer:?}"
        );
    }
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert!(
        !planned.load(Ordering::SeqCst),
        "no plan runs without the lock"
    );
    drop(holder);
    let reply = r#"[{"create":{"_id":"reply","_type":"sanity.comment","parentCommentId":"root"}}]"#;
    write(&lake, "t-new", reply).await.unwrap();
}
