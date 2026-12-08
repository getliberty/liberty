//! Faults the test can cause: a backend terminated in
//! the middle of a statement, stopped there by a [`Gate`]. Every test then
//! judges the whole history with `check`. Covered elsewhere: a commit
//! whose ack is lost after it committed (`write::commit::tests::outcome`),
//! a node gone between commit and sequencing
//! (`commit::log::sweeper_stamps_rows_left_by_a_dead_node`), the retry of
//! a committed publish (`commit::flow::retry_of_committed_publish_is_
//! already_exists`). Human review: transactions and concurrency.

use liberty_store::CommitMode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::check::{Answer, Op, check};
use crate::commit::fixture::{Lake, request};
use crate::gate::{Gate, Lock, terminate};

/// The writer's backend is terminated inside `commit_txn`, after its
/// document rows and before its stamping row: the connection is lost
/// with the commit in flight, so the store settles it (not committed),
/// plans again and commits once. The client sees one success.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_writer_terminated_inside_its_commit_commits_exactly_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let setup = lake
        .commit("t0", r#"[{"create":{"_id":"a","_type":"t","n":0}}]"#)
        .await;
    let gate = Gate::hold(&connect, &lake.db, "txn_pending").await;
    let (store, ds) = (lake.store.clone(), lake.ds.clone());
    let commit = tokio::spawn(async move {
        let inc = r#"[{"patch":{"id":"a","inc":{"n":1}}}]"#;
        store
            .commit(&ds, request("t1", inc, CommitMode::Commit))
            .await
    });
    let writer = Gate::waiter(&lake.db, Lock::Gate, || commit.is_finished())
        .await
        .expect("the commit never reached the gate");
    Gate::disarm(&lake.db).await;
    terminate(&lake.db, writer).await;
    let answer = commit.await.unwrap();
    gate.open().await;

    let history = [
        Op::of("t0".to_owned(), None, setup),
        Op::of("t1".to_owned(), None, answer),
    ];
    assert_eq!(history[1].answer, Answer::Acked, "{history:?}");
    assert_eq!(check(&lake, &history).await, 2);
    let body = lake.body("a").await.unwrap();
    assert!(body.contains(r#""n":1"#), "{body}");
}

/// The sequencer's backend is terminated inside a cycle, after it locked
/// the dataset and before it stamped: the cycle fails, is retried, and
/// every commit (that one's and later ones) is stamped once, gap-free.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_sequencer_terminated_mid_cycle_stamps_everything_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let gate = Gate::hold(&connect, &lake.db, "txn_seq").await;
    let mut history = vec![Op::of(
        "t0".to_owned(),
        None,
        lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t","n":0}}]"#)
            .await,
    )];
    let sequencer = Gate::waiter(&lake.db, Lock::Gate, || false)
        .await
        .expect("the sequencer never reached the gate");
    Gate::disarm(&lake.db).await;
    terminate(&lake.db, sequencer).await;
    gate.open().await;
    for n in 1..=4 {
        let txn = format!("t{n}");
        let inc = r#"[{"patch":{"id":"a","inc":{"n":1}}}]"#;
        let answer = lake.commit(&txn, inc).await;
        history.push(Op::of(txn, None, answer));
    }

    assert!(
        history.iter().all(|op| op.answer == Answer::Acked),
        "{history:?}"
    );
    assert_eq!(check(&lake, &history).await, 5);
}
