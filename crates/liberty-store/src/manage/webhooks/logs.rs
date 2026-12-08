//! A hook's delivery log, as `sanity hooks logs` reads it: its messages and attempts, newest first, in pages. Every read is
//! scoped: a project outside the scope is [`StoreError::ProjectNotFound`],
//! and only live hooks of that project are read.

use liberty_core::{ProjectId, Timestamp, WebhookId};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::delivery::{FailureReason, MessageStatus};
use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::log::invalid;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// A page of a log: skip `offset` entries, then at most `limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPage {
    /// Entries skipped.
    pub offset: u32,
    /// Entries answered at most.
    pub limit: u32,
}

/// A message as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project: ProjectId,
    /// The dataset of its change.
    pub dataset: String,
    /// When it was enqueued.
    pub created_at: Timestamp,
    /// Failed attempts.
    pub failure_count: u32,
    /// Its body.
    pub payload: String,
    /// The last response status.
    pub result_code: Option<i32>,
    /// Where it is.
    pub status: MessageStatus,
}

/// An attempt as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttempt {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project: ProjectId,
    /// Its hook.
    pub hook: WebhookId,
    /// Its message.
    pub message: String,
    /// When it started.
    pub started_at: Timestamp,
    /// When it ended.
    pub finished_at: Timestamp,
    /// How long it took, in milliseconds.
    pub duration_ms: u32,
    /// The response's status.
    pub result_code: Option<i32>,
    /// Why it failed; `None` for a delivery.
    pub failure: Option<FailureReason>,
    /// The start of the response body.
    pub result_body: Option<String>,
}

/// Which attempts a listing keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptFilter<'a> {
    /// Every attempt of the hook.
    Hook,
    /// Those that delivered (`state=success`).
    Succeeded,
    /// Those that failed (`state=failure`).
    Failed,
    /// Those of one message of the hook.
    Message(&'a str),
}

struct AttemptRow {
    attempt_id: String,
    project_id: String,
    webhook_id: String,
    message_id: String,
    started_at: OffsetDateTime,
    finished_at: OffsetDateTime,
    duration_ms: i32,
    result_code: Option<i32>,
    failure_reason: Option<String>,
    result_body: Option<String>,
}

impl ManageCatalog {
    /// The messages of live hook `hook` of `project`, newest first.
    /// O(offset + limit) (`webhook_messages_by_hook`).
    pub async fn webhook_messages(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        hook: &WebhookId,
        page: LogPage,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let rows = sqlx::query!(
            r#"SELECT m.message_id, m.project_id, m.dataset_name, m.created_at,
                      m.failure_count, m.payload, m.result_code, m.status
               FROM public.webhooks w
               JOIN public.webhook_messages m ON m.webhook_id = w.webhook_id
               WHERE w.project_id = ANY($1) AND w.project_id = $2 AND w.webhook_id = $3
                 AND w.deleted_at IS NULL
               ORDER BY m.queue_seq DESC
               OFFSET $4 LIMIT $5"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
            hook.as_str(),
            i64::from(page.offset),
            i64::from(page.limit),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StoredMessage {
                    project: decode("webhook_messages.project_id", row.project_id)?,
                    created_at: timestamp("webhook_messages.created_at", row.created_at)?,
                    failure_count: u32::try_from(row.failure_count).map_err(|error| {
                        invalid("webhook_messages.failure_count", row.failure_count, error)
                    })?,
                    status: MessageStatus::decode(row.status)?,
                    id: row.message_id,
                    dataset: row.dataset_name,
                    payload: row.payload,
                    result_code: row.result_code,
                })
            })
            .collect()
    }

    /// The attempts of live hook `hook` of `project` that `filter` keeps,
    /// newest first. O(offset + limit) (`webhook_attempts_by_hook`, or
    /// `…_by_message` for one message).
    pub async fn webhook_attempts(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        hook: &WebhookId,
        filter: AttemptFilter<'_>,
        page: LogPage,
    ) -> Result<Vec<StoredAttempt>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let (message, failed) = match filter {
            AttemptFilter::Hook => (None, None),
            AttemptFilter::Succeeded => (None, Some(false)),
            AttemptFilter::Failed => (None, Some(true)),
            AttemptFilter::Message(id) => (Some(id), None),
        };
        let rows = sqlx::query_as!(
            AttemptRow,
            r#"SELECT a.attempt_id, a.project_id, a.webhook_id, a.message_id, a.started_at,
                      a.finished_at, a.duration_ms, a.result_code, a.failure_reason,
                      a.result_body
               FROM public.webhooks w
               JOIN public.webhook_attempts a ON a.webhook_id = w.webhook_id
               WHERE w.project_id = ANY($1) AND w.project_id = $2 AND w.webhook_id = $3
                 AND w.deleted_at IS NULL
                 AND ($4::text IS NULL OR a.message_id = $4)
                 AND ($5::bool IS NULL OR (a.failure_reason IS NOT NULL) = $5)
               ORDER BY a.started_at DESC, a.attempt_id DESC
               OFFSET $6 LIMIT $7"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
            hook.as_str(),
            message,
            failed,
            i64::from(page.offset),
            i64::from(page.limit),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter().map(StoredAttempt::try_from).collect()
    }
}

impl TryFrom<AttemptRow> for StoredAttempt {
    type Error = StoreError;

    fn try_from(row: AttemptRow) -> Result<Self, StoreError> {
        Ok(Self {
            project: decode("webhook_attempts.project_id", row.project_id)?,
            hook: decode("webhook_attempts.webhook_id", row.webhook_id)?,
            started_at: timestamp("webhook_attempts.started_at", row.started_at)?,
            finished_at: timestamp("webhook_attempts.finished_at", row.finished_at)?,
            duration_ms: u32::try_from(row.duration_ms)
                .map_err(|error| invalid("webhook_attempts.duration_ms", row.duration_ms, error))?,
            failure: row.failure_reason.map(FailureReason::decode).transpose()?,
            id: row.attempt_id,
            message: row.message_id,
            result_code: row.result_code,
            result_body: row.result_body,
        })
    }
}
