//! A commit whose caller went away mid-commit (review S7): once sent it
//! runs to its answer and schedules the sequencer. Human review:
//! concurrency.

use std::time::Duration;

use liberty_store::CommitMode;
use sqlx::postgres::{PgConnectOptions, PgListener, PgPoolOptions};

use super::fixture::{Lake, request, txn};
use crate::gate::{Gate, Lock};

/// S7: a commit whose caller went away after it was sent (its future
/// dropped, as a client disconnect drops the handler) still schedules the
/// sequencer: it is stamped now, not at the next sweep (no sweeper runs
/// here).
///
/// Every step waits on an event, not on the clock: a [`Gate`] holds the
/// commit inside `commit_txn`, the caller is dropped once `pg_locks` shows
/// the commit waiting there (so it was sent), and the stamp is awaited
/// through the sequencer's wake-up.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_commit_dropped_after_sending_is_still_sequenced(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let gate = Gate::hold(&connect, &lake.db, "documents").await;
    let (store, ds) = (lake.store.clone(), lake.ds.clone());
    let mut commit = tokio::spawn(async move {
        let mutations = r#"[{"create":{"_id":"a","_type":"t"}}]"#;
        store
            .commit(&ds, request("t1", mutations, CommitMode::Commit))
            .await
    });
    if Gate::waiter(&lake.db, Lock::Gate, || commit.is_finished())
        .await
        .is_none()
    {
        let ended = (&mut commit).await;
        panic!("the commit ended before reaching the gate: {ended:?}");
    }
    commit.abort();
    let dropped = commit.await.unwrap_err();
    assert!(dropped.is_cancelled(), "the caller went away mid-commit");
    let mut listener = PgListener::connect_with(&lake.db).await.unwrap();
    listener.listen("liberty").await.unwrap();

    gate.open().await;
    let woken = tokio::time::timeout(Duration::from_secs(5), listener.recv())
        .await
        .expect("t1 was never sequenced")
        .unwrap();

    assert_eq!(woken.payload(), lake.ds.id.to_string());
    assert!(
        lake.store
            .seq_of(&lake.ds, &txn("t1"))
            .await
            .unwrap()
            .is_some()
    );
}
