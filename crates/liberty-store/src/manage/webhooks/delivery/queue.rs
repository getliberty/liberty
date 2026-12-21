//! The send side: claiming the head of hooks' queues, settling an attempt,
//! cancelling what disabled or deleted hooks still had queued, and pruning
//! finished messages.
//!
//! **One message in flight per hook, oldest first.** A hook's head is its
//! unfinished message with the lowest `queue_seq`; only a head is claimed,
//! and only while it is due and not leased. A claim locks it
//! (`FOR UPDATE SKIP LOCKED`), marks it `sending` and leases it to the
//! claimer's token until `now() + lease`; the next message of that hook is
//! not a head until this one finishes, so two nodes never send one hook's
//! messages at once or out of order. A hook with a message `sending` under
//! a live lease has no due head either: a `*` hook's messages come from
//! several datasets' cursors, so one committed late can take a lower
//! `queue_seq` than the message in flight. A worker that dies loses its
//! lease when it expires and the message is claimed again (at-least-once;
//! the receiver deduplicates on `idempotency-key`).

use std::time::Duration;

use liberty_core::{DatasetName, TransactionId, WebhookId};

use super::{FailureReason, MessageStatus, WebhookOutbox};
use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::log::invalid;
use crate::pool::ExecQueryExt as _;

/// A message claimed for one attempt.
#[derive(Debug, Clone)]
pub struct ClaimedMessage {
    /// Its id (the `idempotency-key`).
    pub id: String,
    /// The hook it is for.
    pub webhook: WebhookId,
    /// The dataset the change happened in.
    pub dataset: DatasetName,
    /// The changed document, as stored.
    pub document: String,
    /// The change's transaction.
    pub transaction: TransactionId,
    /// When that transaction committed.
    pub transaction_time: liberty_core::Timestamp,
    /// `create`, `update` or `delete`.
    pub operation: String,
    /// The body to send.
    pub payload: String,
    /// Failed attempts so far.
    pub failure_count: u32,
}

/// How an attempt ended, as recorded.
#[derive(Debug, Clone, Copy)]
pub struct AttemptRecord<'a> {
    /// The attempt's id.
    pub id: &'a str,
    /// How long it took.
    pub duration: Duration,
    /// The response's status, when one arrived.
    pub result_code: Option<u16>,
    /// Why it failed; `None` for a delivery.
    pub failure: Option<FailureReason>,
    /// The start of the response body.
    pub result_body: Option<&'a str>,
}

/// Where a claimed message goes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextState {
    /// Delivered.
    Delivered,
    /// Failed; tried again after the wait.
    Retry(Duration),
    /// Failed for good.
    Failed,
    /// Its hook was disabled or deleted, or can no longer be read.
    Canceled,
}

/// A claimed row as the claim returns it.
struct ClaimedRow {
    message_id: String,
    webhook_id: String,
    dataset_name: String,
    document_id: String,
    transaction_id: String,
    transaction_time: time::OffsetDateTime,
    operation: String,
    payload: String,
    failure_count: i32,
}

impl TryFrom<ClaimedRow> for ClaimedMessage {
    type Error = StoreError;

    fn try_from(row: ClaimedRow) -> Result<Self, StoreError> {
        Ok(Self {
            webhook: decode("webhook_messages.webhook_id", row.webhook_id)?,
            dataset: decode("webhook_messages.dataset_name", row.dataset_name)?,
            transaction: decode("webhook_messages.transaction_id", row.transaction_id)?,
            transaction_time: timestamp("webhook_messages.transaction_time", row.transaction_time)?,
            failure_count: u32::try_from(row.failure_count).map_err(|error| {
                invalid("webhook_messages.failure_count", row.failure_count, error)
            })?,
            id: row.message_id,
            document: row.document_id,
            operation: row.operation,
            payload: row.payload,
        })
    }
}

impl WebhookOutbox {
    /// Claims at most `limit` due heads of distinct hooks' queues, leasing
    /// each to `token` for `lease`. O(unfinished messages) to find the
    /// heads (`webhook_messages_pending`), then one row each. A message
    /// that cannot be read fails for good and is not returned.
    pub async fn claim(
        &self,
        token: &str,
        limit: u32,
        lease: Duration,
    ) -> Result<Vec<ClaimedMessage>, StoreError> {
        let rows = sqlx::query_as!(
            ClaimedRow,
            r#"WITH heads AS (
                 SELECT DISTINCT ON (m.webhook_id) m.message_id
                 FROM public.webhook_messages m
                 WHERE m.status IN ('queued', 'sending', 'transientFailure')
                 ORDER BY m.webhook_id, m.queue_seq),
               due AS (
                 SELECT m.message_id
                 FROM public.webhook_messages m
                 JOIN heads h ON h.message_id = m.message_id
                 JOIN public.webhooks w ON w.webhook_id = m.webhook_id
                 WHERE m.status IN ('queued', 'sending', 'transientFailure')
                   AND m.next_attempt_at <= now()
                   AND (m.lease_until IS NULL OR m.lease_until < now())
                   AND w.deleted_at IS NULL AND NOT w.is_disabled
                   AND NOT EXISTS (
                     SELECT 1 FROM public.webhook_messages f
                     WHERE f.webhook_id = m.webhook_id AND f.status = 'sending'
                       AND f.lease_until >= now() AND f.message_id <> m.message_id)
                 ORDER BY m.next_attempt_at, m.queue_seq
                 LIMIT $1
                 FOR UPDATE OF m SKIP LOCKED)
               UPDATE public.webhook_messages m
               SET status = 'sending', lease_token = $2, updated_at = now(),
                   lease_until = now() + make_interval(secs => $3)
               FROM due WHERE m.message_id = due.message_id
               RETURNING m.message_id, m.webhook_id, m.dataset_name, m.document_id,
                         m.transaction_id, m.transaction_time, m.operation, m.payload,
                         m.failure_count"#,
            i64::from(limit),
            token,
            lease.as_secs_f64(),
        )
        .fetch_all(&self.pool)
        .await?;
        let mut claimed = Vec::with_capacity(rows.len());
        for row in rows {
            let id = row.message_id.clone();
            match ClaimedMessage::try_from(row) {
                Ok(message) => claimed.push(message),
                // Reading it again gives the same answer: it must not hold
                // up its hook, nor the other messages of this claim.
                Err(error) => {
                    tracing::error!(message = %id, %error, "an unreadable webhook message failed");
                    self.finish(&id, token, None, NextState::Failed).await?;
                }
            }
        }
        Ok(claimed)
    }

    /// Records `attempt` (when one was made) and moves message `id` to
    /// `next`, if `token` still holds its lease; `false` when the lease
    /// was lost (another worker claimed it after it expired): the attempt
    /// is recorded, the message is left to that worker. One statement.
    pub async fn finish(
        &self,
        id: &str,
        token: &str,
        attempt: Option<AttemptRecord<'_>>,
        next: NextState,
    ) -> Result<bool, StoreError> {
        let (status, failed, delay) = match next {
            NextState::Delivered => (MessageStatus::Success, false, Duration::ZERO),
            NextState::Retry(after) => (MessageStatus::TransientFailure, true, after),
            NextState::Failed => (MessageStatus::Failure, true, Duration::ZERO),
            NextState::Canceled => (MessageStatus::Canceled, false, Duration::ZERO),
        };
        let duration = attempt.map(|a| duration_ms(a.duration)).transpose()?;
        let settled = sqlx::query_scalar!(
            r#"WITH settled AS (
                 UPDATE public.webhook_messages
                 SET status = $3, failure_count = failure_count + $4::int,
                     result_code = coalesce($7, result_code),
                     next_attempt_at = now() + make_interval(secs => $5),
                     lease_token = NULL, lease_until = NULL, updated_at = now()
                 WHERE message_id = $1 AND lease_token = $2
                 RETURNING message_id),
               attempt AS (
                 INSERT INTO public.webhook_attempts (attempt_id, message_id, webhook_id,
                   project_id, started_at, duration_ms, result_code, failure_reason, result_body)
                 SELECT $6, m.message_id, m.webhook_id, m.project_id,
                        now() - make_interval(secs => $8::int / 1000.0), $8::int, $7, $9, $10
                 FROM public.webhook_messages m
                 WHERE m.message_id = $1 AND $6::text IS NOT NULL
                 RETURNING attempt_id)
               SELECT EXISTS (SELECT 1 FROM settled) AS "settled!""#,
            id,
            token,
            status.as_str(),
            i32::from(failed),
            delay.as_secs_f64(),
            attempt.map(|a| a.id),
            attempt.and_then(|a| a.result_code).map(i32::from),
            duration,
            attempt.and_then(|a| a.failure).map(FailureReason::as_str),
            attempt.and_then(|a| a.result_body),
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(settled)
    }

    /// Cancels the unfinished messages of disabled and deleted hooks (an
    /// in-flight one finishes first). Returns how many.
    pub async fn cancel_inactive(&self) -> Result<u64, StoreError> {
        sqlx::query!(
            r#"UPDATE public.webhook_messages m
               SET status = 'canceled', lease_token = NULL, lease_until = NULL, updated_at = now()
               FROM public.webhooks w
               WHERE w.webhook_id = m.webhook_id
                 AND (w.deleted_at IS NOT NULL OR w.is_disabled)
                 AND (m.status IN ('queued', 'transientFailure')
                      OR (m.status = 'sending' AND m.lease_until < now()))"#,
        )
        .execute_affected(&self.pool)
        .await
    }

    /// Deletes at most `limit` messages (and their attempts) that finished
    /// more than `retention` ago, oldest first. Returns how many.
    pub async fn prune(&self, retention: Duration, limit: u32) -> Result<u64, StoreError> {
        let done = sqlx::query!(
            r#"DELETE FROM public.webhook_messages
               WHERE message_id IN (
                 SELECT message_id FROM public.webhook_messages
                 WHERE status IN ('success', 'failure', 'canceled')
                   AND updated_at < now() - make_interval(secs => $1)
                 ORDER BY updated_at
                 LIMIT $2)"#,
            retention.as_secs_f64(),
            i64::from(limit),
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}

/// `duration` in whole milliseconds (`webhook_attempts.duration_ms`).
fn duration_ms(duration: Duration) -> Result<i32, StoreError> {
    i32::try_from(duration.as_millis())
        .map_err(|error| invalid("webhook_attempts.duration_ms", duration, error))
}
