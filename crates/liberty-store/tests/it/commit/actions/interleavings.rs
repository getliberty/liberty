//! Deterministic interleavings of an action with a write committed between
//! its read and its `commit_txn`: the family guard (`p_family_ids`,
//! `p_family_revs`) must notice the family changed and re-plan. Without
//! the guard both tests fail. Human review: transactions and concurrency.

use std::sync::Arc;
use std::time::Duration;

use liberty_mutate::{Action, ActionErrorKind, DeleteHistory};
use liberty_store::{CommitError, CommitOutcome};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::flow::{edit, id};
use crate::commit::fixture::Lake;

/// Holds family `base` exclusively in a transaction, starts `actions`
/// (which read, plan, and then wait on that lock in `commit_txn`), runs
/// `sql` in the holding transaction, commits it, and returns the action's
/// result.
async fn interleave(
    lake: &Arc<Lake>,
    base: &str,
    sql: &'static str,
    actions: Vec<Action>,
) -> Result<CommitOutcome, CommitError> {
    let mut tx = lake.db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(liberty_write.family_lock_key($1, $2))")
        .bind(lake.ds.id)
        .bind(base)
        .execute(&mut *tx)
        .await
        .unwrap();
    let acting = Arc::clone(lake);
    let task = tokio::spawn(async move { acting.act("act1", actions).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!task.is_finished(), "the action did not wait on the lock");
    sqlx::query(sql)
        .bind(lake.ds.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    task.await.unwrap()
}

/// A version created after the delete read its family is a member the
/// delete did not list: the re-plan refuses it instead of orphaning it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_delete_refuses_a_version_created_after_its_read(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let delete = Action::Delete {
        published: id("a"),
        include_drafts: Vec::new(),
        history: DeleteHistory::Keep,
    };
    let result = interleave(
        &lake,
        "a",
        r#"INSERT INTO documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
           VALUES ($1, 'versions.r1.a', 't', 'x1', now(), now(),
                   '{"_id":"versions.r1.a","_type":"t","_rev":"x1"}',
                   '{"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}')"#,
        vec![delete],
    )
    .await;
    assert!(
        matches!(&result, Err(CommitError::Action { index: 0, kind })
            if matches!(**kind, ActionErrorKind::UnlistedDraft { .. })),
        "{result:?}"
    );
    assert!(lake.body("a").await.is_some(), "the refused delete wrote");
}

/// An edit with no draft yet copies the published document; one updated
/// after the read is copied as it is now, not as it was read.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_edit_without_a_draft_copies_the_published_document_as_committed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    interleave(
        &lake,
        "a",
        r#"UPDATE documents SET body = '{"_id":"a","_type":"t","_rev":"x2","n":2}', rev = 'x2'
           WHERE dataset_id = $1 AND id = 'a'"#,
        vec![edit("a", r#"{"set":{"m":1}}"#)],
    )
    .await
    .unwrap();
    let draft = lake.body("drafts.a").await.unwrap();
    assert!(
        draft.contains(r#""n":2"#) && draft.contains(r#""m":1"#),
        "the draft copied a stale published document: {draft}"
    );
}
