//! Concurrent commits through `Store::commit`: no lost update, no
//! deadlock, and the right answer for each loser. Human review:
//! concurrency.

use std::sync::Arc;
use std::time::Duration;

use liberty_mutate::MutationErrorKind;
use liberty_store::CommitError;
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::actions::flow::edit;
use super::fixture::Lake;

/// Runs `n` commits at once, `make(i)` giving each its transaction id and
/// mutations.
async fn at_once(
    lake: &Arc<Lake>,
    n: usize,
    make: impl Fn(usize) -> (String, String),
) -> Vec<Result<(), CommitError>> {
    let tasks: Vec<_> = (0..n)
        .map(|i| {
            let (lake, (txn, mutations)) = (Arc::clone(lake), make(i));
            tokio::spawn(async move { lake.commit(&txn, &mutations).await.map(drop) })
        })
        .collect();
    let mut answers = Vec::with_capacity(n);
    for task in tasks {
        answers.push(task.await.unwrap());
    }
    answers
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn create_race_on_same_id_one_wins_other_already_exists(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    let answers = at_once(&lake, 8, |i| {
        (
            format!("t{i}"),
            r#"[{"create":{"_id":"a","_type":"t"}}]"#.to_owned(),
        )
    })
    .await;
    let won = answers.iter().filter(|answer| answer.is_ok()).count();
    assert_eq!(won, 1, "{answers:?}");
    for answer in answers.iter().filter(|answer| answer.is_err()) {
        assert!(
            matches!(answer, Err(CommitError::Mutation(e)) if matches!(e.kind, MutationErrorKind::AlreadyExists)),
            "{answer:?}"
        );
    }
}

/// The same transaction id on disjoint documents at once: one commits,
/// the others answer "exists" (never a raw unique violation).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn duplicate_transaction_id_on_disjoint_documents_is_already_exists(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    let answers = at_once(&lake, 6, |i| {
        (
            "same".to_owned(),
            format!(r#"[{{"create":{{"_id":"d{i}","_type":"t"}}}}]"#),
        )
    })
    .await;
    assert_eq!(
        answers.iter().filter(|answer| answer.is_ok()).count(),
        1,
        "{answers:?}"
    );
    assert!(
        answers
            .iter()
            .all(|answer| answer.is_ok() || matches!(answer, Err(CommitError::TransactionExists))),
        "{answers:?}"
    );
}

/// Many writers increment one document without a precondition: each
/// acknowledged increment is in the final value (a stale plan re-reads).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn hot_document_writers_lose_no_update(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t","n":0}}]"#)
        .await
        .unwrap();
    let answers = at_once(&lake, 16, |i| {
        (
            format!("t{}", i + 1),
            r#"[{"patch":{"id":"a","inc":{"n":1}}}]"#.to_owned(),
        )
    })
    .await;
    let acked = answers.iter().filter(|answer| answer.is_ok()).count();
    assert!(
        answers
            .iter()
            .all(|answer| answer.is_ok() || matches!(answer, Err(CommitError::Conflict))),
        "{answers:?}"
    );
    let body: Value = lake.body("a").await.unwrap().parse().unwrap();
    let n = body.get("n").and_then(Value::as_f64).unwrap();
    assert_eq!(n.to_string(), acked.to_string());
}

/// Two writers each change {x, y} in opposite orders, first through
/// mutations and then through document actions. A deadlock the
/// retry loop absorbed would still count in `pg_stat_database.deadlocks`
/// (review S12), so that must not grow.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn multi_document_transactions_in_opposite_order_never_deadlock(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit(
        "t0",
        r#"[{"create":{"_id":"x","_type":"t"}},{"create":{"_id":"y","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    let before = deadlocks(&lake).await;
    for round in 0..20 {
        let answers = at_once(&lake, 2, |i| {
            let (first, second) = if i == 0 { ("x", "y") } else { ("y", "x") };
            (
                format!("r{round}-{i}"),
                format!(
                    r#"[{{"patch":{{"id":"{first}","set":{{"by":{i}}}}}}},{{"patch":{{"id":"{second}","set":{{"by":{i}}}}}}}]"#
                ),
            )
        })
        .await;
        assert!(
            answers.iter().all(Result::is_ok),
            "round {round}: {answers:?}"
        );
        // Actions take the two family locks exclusively before row locks.
        // Use the same documents, reversed between the two transactions.
        let change = |id| edit(id, r#"{"inc":{"n":1}}"#);
        let forward = format!("forward-{round}");
        let reverse = format!("reverse-{round}");
        let (left, right) = tokio::join!(
            lake.act(&forward, vec![change("x"), change("y")]),
            lake.act(&reverse, vec![change("y"), change("x")]),
        );
        left.unwrap();
        right.unwrap();
    }
    // Backends flush their counters at most once a second when idle.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(deadlocks(&lake).await, before, "a commit deadlocked");
}

/// Deadlocks detected in this test's database so far.
async fn deadlocks(lake: &Lake) -> i64 {
    sqlx::query_scalar("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .fetch_one(&lake.db)
        .await
        .unwrap()
}
