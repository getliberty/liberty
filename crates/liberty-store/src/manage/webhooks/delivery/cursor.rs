//! The enqueue side: which datasets have hooks, and each dataset's cursor
//! over its sequenced log. [`WebhookOutbox::lock_cursor`] creates a missing
//! cursor in a statement of its own (committed at once, so no node ever
//! waits on another's uncommitted cursor row for longer than that
//! statement), then opens a transaction holding the dataset's cursor row
//! (`FOR UPDATE SKIP LOCKED`: one node enqueues a dataset at a time, the
//! others skip it); [`CursorLock::enqueue`] inserts
//! messages in it and [`CursorLock::commit`] advances the cursor in the same
//! transaction, so a transaction's messages are enqueued once and none is
//! skipped. A unique `(hook, transaction, document)` row guards the rest.
//!
//! A new cursor starts after the last transaction committed before its
//! earliest live hook was created (and at most `lookback` ago): a hook
//! fires for what changed after it was made, never for history.

use std::time::Duration;

use liberty_core::{DatasetScope, TransactionId, WebhookId};
use sqlx::{Postgres, Transaction};

use super::WebhookOutbox;
use crate::catalog::{DatasetHandle, decode};
use crate::error::StoreError;
use crate::log::Seq;
use crate::log::invalid;
use crate::pool::{ExecQueryExt as _, TrackedPool};

/// A message to enqueue.
#[derive(Debug, Clone, Copy)]
pub struct NewMessage<'a> {
    /// Its id: the `idempotency-key` of every attempt.
    pub id: &'a str,
    /// The hook it is for.
    pub webhook: &'a WebhookId,
    /// The changed document, as stored.
    pub document: &'a str,
    /// The change's transaction.
    pub transaction: &'a TransactionId,
    /// When that transaction committed, in Unix microseconds.
    pub transaction_micros: i64,
    /// `create`, `update` or `delete`.
    pub operation: &'static str,
    /// The body every attempt sends.
    pub payload: &'a str,
    /// `queued`, or `failure` for a change whose payload could not be
    /// built (the hook's logs show it; nothing is sent).
    pub failed: bool,
}

/// One dataset's cursor, locked until [`CursorLock::commit`] (or drop,
/// which rolls back: nothing enqueued, the cursor where it was).
#[derive(Debug)]
pub struct CursorLock {
    tx: Transaction<'static, Postgres>,
    dataset: DatasetHandle,
    seq: Seq,
}

impl WebhookOutbox {
    /// Live datasets with at least one live hook, the one visited longest
    /// ago first (every visit touches its cursor), at most `limit`.
    /// O(live hooks × their datasets).
    pub async fn hooked_datasets(&self, limit: u32) -> Result<Vec<DatasetHandle>, StoreError> {
        let rows = sqlx::query!(
            r#"WITH hooked AS (
                 SELECT DISTINCT d.dataset_id, d.project_id, d.name, d.acl_mode
                 FROM public.webhooks w
                 JOIN public.live_datasets d ON d.project_id = w.project_id
                  AND (w.dataset_name = '*' OR d.name = w.dataset_name)
                 WHERE w.deleted_at IS NULL
                   AND NOT EXISTS (
                     SELECT 1 FROM public.mirror_state m WHERE m.dataset_id = d.dataset_id
                   ))
               SELECT h.dataset_id AS "dataset_id!", h.project_id AS "project_id!",
                      h.name AS "name!", h.acl_mode AS "acl_mode!"
               FROM hooked h
               LEFT JOIN public.webhook_cursors c ON c.dataset_id = h.dataset_id
               ORDER BY c.updated_at NULLS FIRST, h.dataset_id
               LIMIT $1"#,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(DatasetHandle {
                    id: row.dataset_id,
                    scope: DatasetScope {
                        project: decode("datasets.project_id", row.project_id)?,
                        dataset: decode("datasets.name", row.name)?,
                    },
                    acl_mode: decode("datasets.acl_mode", row.acl_mode)?,
                })
            })
            .collect()
    }

    /// Removes the cursors of datasets left without a live hook (a hook
    /// made later starts a new one). Returns how many.
    pub async fn drop_idle_cursors(&self) -> Result<u64, StoreError> {
        sqlx::query!(
            r#"DELETE FROM public.webhook_cursors c
               WHERE NOT EXISTS (
                 SELECT 1 FROM public.live_datasets d
                 JOIN public.webhooks w ON w.project_id = d.project_id
                  AND (w.dataset_name = '*' OR d.name = w.dataset_name)
                 WHERE d.dataset_id = c.dataset_id AND w.deleted_at IS NULL)"#,
        )
        .execute_affected(&self.pool)
        .await
    }

    /// Locks `ds`'s cursor, creating it when missing; `None` when another
    /// node holds it (or a pass removed it meanwhile). A new cursor's
    /// start walks the log back from its head to the hooks' creation:
    /// O(transactions in the last `lookback`).
    pub async fn lock_cursor(
        &self,
        ds: &DatasetHandle,
        lookback: Duration,
    ) -> Result<Option<CursorLock>, StoreError> {
        create(&self.pool, ds.id, lookback).await?;
        let mut tx = self.pool.begin_owned().await?;
        let locked = sqlx::query_scalar!(
            "SELECT c.seq FROM public.webhook_cursors c
             WHERE c.dataset_id = $1
               AND NOT EXISTS (
                 SELECT 1 FROM public.mirror_state m WHERE m.dataset_id = c.dataset_id
               )
             FOR UPDATE SKIP LOCKED",
            ds.id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(seq) = locked else {
            return Ok(None);
        };
        let seq = u64::try_from(seq).map_err(|error| invalid("webhook_cursors.seq", seq, error))?;
        Ok(Some(CursorLock {
            tx,
            dataset: ds.clone(),
            seq: Seq::from(seq),
        }))
    }
}

/// Inserts `ds`'s cursor at its start unless it exists, in one statement
/// of its own (its own transaction): a cursor another node is creating
/// holds this one back only for that node's statement.
async fn create(pool: &TrackedPool, ds: i32, lookback: Duration) -> Result<(), StoreError> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM public.webhook_cursors WHERE dataset_id = $1) AS "exists!""#,
        ds,
    )
    .fetch_one(pool)
    .await?;
    if exists {
        return Ok(());
    }
    sqlx::query!(
        r#"WITH floor AS (
             SELECT GREATEST(min(w.created_at), now() - make_interval(secs => $2)) AS at
             FROM public.live_datasets d
             JOIN public.webhooks w ON w.project_id = d.project_id
              AND (w.dataset_name = '*' OR d.name = w.dataset_name)
             WHERE d.dataset_id = $1 AND w.deleted_at IS NULL)
           INSERT INTO public.webhook_cursors (dataset_id, seq)
           SELECT $1, coalesce((
             SELECT s.seq FROM public.txn_seq s
             JOIN public.txn_index i ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
             WHERE s.dataset_id = $1 AND i.committed_at < (SELECT at FROM floor)
               AND s.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
             ORDER BY s.seq DESC LIMIT 1), 0)
           ON CONFLICT (dataset_id) DO NOTHING"#,
        ds,
        lookback.as_secs_f64(),
    )
    .execute(pool)
    .await?;
    Ok(())
}

impl CursorLock {
    /// The dataset.
    pub fn dataset(&self) -> &DatasetHandle {
        &self.dataset
    }

    /// The last transaction enqueued.
    pub fn seq(&self) -> Seq {
        self.seq
    }

    /// Inserts `messages` in order (their queue order); one already
    /// enqueued for its hook, transaction and document is left as it is.
    /// One statement. Returns how many were inserted.
    pub async fn enqueue(&mut self, messages: &[NewMessage<'_>]) -> Result<u64, StoreError> {
        if messages.is_empty() {
            return Ok(0);
        }
        let micros: Vec<i64> = messages.iter().map(|m| m.transaction_micros).collect();
        let status = |m: &NewMessage<'_>| if m.failed { "failure" } else { "queued" };
        let done = sqlx::query!(
            r#"INSERT INTO public.webhook_messages (message_id, webhook_id, project_id,
                 dataset_name, document_id, transaction_id, transaction_time, operation,
                 payload, status)
               SELECT m.id, m.hook, $1, $2, m.doc, m.txn,
                      'epoch'::timestamptz + m.micros * interval '1 microsecond',
                      m.op, m.payload, m.status
               FROM UNNEST($3::text[], $4::text[], $5::text[], $6::text[], $7::int8[],
                           $8::text[], $9::text[], $10::text[])
                    WITH ORDINALITY AS m(id, hook, doc, txn, micros, op, payload, status, n)
               ORDER BY m.n
               ON CONFLICT (webhook_id, transaction_id, document_id) DO NOTHING"#,
            self.dataset.scope.project.as_ref(),
            self.dataset.scope.dataset.as_str(),
            &column(messages, |m| m.id) as &[&str],
            &column(messages, |m| m.webhook.as_str()) as &[&str],
            &column(messages, |m| m.document) as &[&str],
            &column(messages, |m| m.transaction.as_str()) as &[&str],
            &micros,
            &column(messages, |m| m.operation) as &[&str],
            &column(messages, |m| m.payload) as &[&str],
            &messages.iter().map(status).collect::<Vec<_>>() as &[&str],
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected())
    }

    /// Moves the cursor to `to` (at or after where it was) and commits
    /// everything enqueued with it.
    pub async fn commit(mut self, to: Seq) -> Result<(), StoreError> {
        if to < self.seq {
            return Err(StoreError::Invariant("a webhook cursor never moves back"));
        }
        let to = i64::try_from(to.get())
            .map_err(|error| invalid("webhook_cursors.seq", to.get(), error))?;
        sqlx::query!(
            "UPDATE public.webhook_cursors SET seq = $2, updated_at = now() WHERE dataset_id = $1",
            self.dataset.id,
            to,
        )
        .execute(&mut *self.tx)
        .await?;
        self.tx.commit().await?;
        Ok(())
    }
}

/// One text field of every message, in order: a column of the insert.
fn column<'m>(
    messages: &'m [NewMessage<'m>],
    field: impl Fn(&'m NewMessage<'m>) -> &'m str,
) -> Vec<&'m str> {
    messages.iter().map(field).collect()
}
