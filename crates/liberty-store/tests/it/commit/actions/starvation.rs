//! Liveness of an action under a writer that keeps changing its family
//! (audit `store/action-retry-starvation`): every optimistic attempt
//! re-checks its family under the lock and re-plans when it changed, so a
//! family changed before every attempt would refuse the action forever. The
//! last attempt locks the family first and reads under the lock, so it
//! commits. Human review: transactions and concurrency.
//!
//! Deterministic, no sleeps: the test holds the dataset lock every commit
//! shares (session form, the same lock tag as `commit_txn`'s transaction
//! form), so each attempt stops at it. When `pg_locks` shows the action
//! waiting there, the test rewrites the draft and, in one statement, lets
//! the attempt through and queues for the lock again: the queued request
//! is granted when that attempt ends, before the next attempt can ask.

use std::sync::Arc;

use liberty_store::CommitOutcome;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use super::flow::publish;
use crate::commit::fixture::Lake;
use crate::gate::{Gate, Lock};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_action_commits_although_its_family_changes_before_every_attempt(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"drafts.a","_type":"t","n":0}}]"#)
        .await
        .unwrap();
    let mut gate = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(liberty_write.dataset_lock_class(), $1)")
        .bind(lake.ds.id)
        .execute(&mut gate)
        .await
        .unwrap();
    let acting = Arc::clone(&lake);
    let action = tokio::spawn(async move { acting.act("act1", vec![publish("a", None)]).await });

    let mut changes = 0_u32;
    let at_the_gate = || Gate::waiter(&lake.db, Lock::Dataset(lake.ds.id), || action.is_finished());
    while at_the_gate().await.is_some() {
        changes += 1;
        sqlx::query(
            "UPDATE documents SET rev = $2,
                    body = format('{\"_id\":\"drafts.a\",\"_type\":\"t\",\"_rev\":\"%s\",\"n\":%s}', $2, $3)
              WHERE dataset_id = $1 AND id = 'drafts.a'",
        )
        .bind(lake.ds.id)
        .bind(format!("w{changes}"))
        .bind(i64::from(changes))
        .execute(&lake.db)
        .await
        .unwrap();
        sqlx::query(
            "SELECT pg_advisory_unlock(liberty_write.dataset_lock_class(), $1),
                    pg_advisory_lock(liberty_write.dataset_lock_class(), $1)",
        )
        .bind(lake.ds.id)
        .execute(&mut gate)
        .await
        .unwrap();
    }
    let result = action.await.unwrap();

    let attempts = u32::from(lake.store.write_limits().commit_retries) + 1;
    assert_eq!(changes, attempts, "every attempt met a changed family");
    assert!(
        matches!(result, Ok(CommitOutcome::Committed(_))),
        "{result:?}"
    );
    let published = lake.body("a").await.unwrap();
    assert!(
        published.contains(&format!(r#""n":{changes}"#)),
        "the publish read the family before the last change: {published}"
    );
    assert_eq!(lake.body("drafts.a").await, None);
}
