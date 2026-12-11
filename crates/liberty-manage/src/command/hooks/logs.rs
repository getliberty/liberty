//! A hook's delivery log (`hook.messages`, `hook.attempts`, `hook.attempt`:
//! `sanity hooks logs` and `hooks attempt`): its messages and attempts,
//! newest first, in pages of at most
//! [`ManagementLimits::MAX_WEBHOOK_LOG_PAGE`]. A missing hook, another
//! project's hook and an attempt of either are all `Missing::Webhook`.

use std::future::Future;

use liberty_core::{ManagementLimits, ProjectId, WebhookId};
use liberty_store::{AttemptFilter, LogPage, ManageCatalog, StoredAttempt, StoredMessage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::audit::Subject;
use crate::error::{Error, Missing, Result, ValidationError};
use crate::service::{Call, ManageTx, ReadCommand, Validate};

/// `hook.messages`: a webhook's messages, newest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Messages {
    /// The project.
    pub project: ProjectId,
    /// The webhook.
    pub hook: WebhookId,
    /// Entries to skip.
    #[serde(default)]
    pub offset: Option<u32>,
    /// Entries to answer at most (25 when absent; at most 100).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Which attempts `hook.attempts` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AttemptState {
    /// Those that delivered.
    Success,
    /// Those that failed.
    Failure,
}

/// `hook.attempts`: a webhook's attempts, or one message's, newest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attempts {
    /// The project.
    pub project: ProjectId,
    /// The webhook.
    pub hook: WebhookId,
    /// Only this message's attempts.
    #[serde(default)]
    pub message: Option<String>,
    /// Only those that delivered, or only those that failed.
    #[serde(default)]
    pub state: Option<AttemptState>,
    /// Entries to skip.
    #[serde(default)]
    pub offset: Option<u32>,
    /// Entries to answer at most (25 when absent; at most 100).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `hook.attempt`: one delivery attempt of a transaction webhook of the
/// project (`sanity hooks attempt`). Liberty has document webhooks only,
/// so it answers not found, as the reference does for theirs.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    /// The project.
    pub project: ProjectId,
    /// The attempt.
    pub attempt: String,
}

/// A message: one change a hook fired on, and where its delivery is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// Its id (every attempt's `idempotency-key`).
    pub id: String,
    /// Its project.
    pub project: ProjectId,
    /// The dataset of its change.
    pub dataset: String,
    /// When it was enqueued (RFC 3339).
    pub created_at: String,
    /// Its failed attempts.
    pub failure_count: u32,
    /// The body it sends.
    pub payload: String,
    /// The last response status.
    pub result_code: Option<i32>,
    /// `queued`, `sending`, `transientFailure`, `success`, `failure` or
    /// `canceled`.
    pub status: String,
}

/// One delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAttempt {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project: ProjectId,
    /// Its hook.
    pub hook: WebhookId,
    /// Its message.
    pub message: String,
    /// When it started (RFC 3339).
    pub created_at: String,
    /// When it ended (RFC 3339).
    pub updated_at: String,
    /// `http`, `network`, `timeout` or `other`; `None` when it delivered.
    pub failure_reason: Option<String>,
    /// The response status.
    pub result_code: Option<i32>,
    /// The start of the response body.
    pub result_body: Option<String>,
    /// How long it took, in milliseconds.
    pub duration: u32,
}

impl From<StoredMessage> for Message {
    fn from(stored: StoredMessage) -> Self {
        Self {
            id: stored.id,
            project: stored.project,
            dataset: stored.dataset,
            created_at: stored.created_at.event_text(),
            failure_count: stored.failure_count,
            payload: stored.payload,
            result_code: stored.result_code,
            status: stored.status.as_str().to_owned(),
        }
    }
}

impl From<StoredAttempt> for DeliveryAttempt {
    fn from(stored: StoredAttempt) -> Self {
        Self {
            id: stored.id,
            project: stored.project,
            hook: stored.hook,
            message: stored.message,
            created_at: stored.started_at.event_text(),
            updated_at: stored.finished_at.event_text(),
            failure_reason: stored.failure.map(|reason| reason.as_str().to_owned()),
            result_code: stored.result_code,
            result_body: stored.result_body,
            duration: stored.duration_ms,
        }
    }
}

/// The page `offset` and `limit` ask for.
fn page(offset: Option<u32>, limit: Option<u32>) -> std::result::Result<LogPage, ValidationError> {
    let limit = limit.unwrap_or(ManagementLimits::WEBHOOK_LOG_PAGE);
    let max = ManagementLimits::MAX_WEBHOOK_LOG_PAGE;
    if limit == 0 || limit > max {
        return Err(ValidationError::Field {
            field: "limit",
            reason: format!("must be between 1 and {max}"),
        });
    }
    Ok(LogPage {
        offset: offset.unwrap_or(0),
        limit,
    })
}

/// The page `offset` and `limit` ask for of `hook`'s log; `Missing::Webhook`
/// unless `hook` is a live hook of `project`. The bounds are checked first.
async fn live_page(
    call: &Call<'_>,
    tx: &mut ManageTx,
    (project, hook): (&ProjectId, &WebhookId),
    (offset, limit): (Option<u32>, Option<u32>),
) -> Result<LogPage> {
    let page = page(offset, limit)?;
    ManageCatalog::webhook(tx.conn(), call.scope(), project, hook)
        .await?
        .ok_or(Error::NotFound(Missing::Webhook))?;
    Ok(page)
}

impl Validate for Messages {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        page(self.offset, self.limit).map(drop)
    }
}

impl ReadCommand for Messages {
    fn reads(&self) -> Subject {
        Subject::Webhook(self.hook.clone())
    }

    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Vec<Message>> {
        let place = (&self.project, &self.hook);
        let page = live_page(call, tx, place, (self.offset, self.limit)).await?;
        let (project, hook) = place;
        let rows =
            ManageCatalog::webhook_messages(tx.conn(), call.scope(), project, hook, page).await?;
        Ok(rows.into_iter().map(Message::from).collect())
    }
}

impl Validate for Attempts {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        page(self.offset, self.limit).map(drop)
    }
}

impl ReadCommand for Attempts {
    fn reads(&self) -> Subject {
        Subject::Webhook(self.hook.clone())
    }

    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Vec<DeliveryAttempt>> {
        let place = (&self.project, &self.hook);
        let page = live_page(call, tx, place, (self.offset, self.limit)).await?;
        let filter = match (self.message.as_deref(), self.state) {
            (Some(message), _) => AttemptFilter::Message(message),
            (None, Some(AttemptState::Success)) => AttemptFilter::Succeeded,
            (None, Some(AttemptState::Failure)) => AttemptFilter::Failed,
            (None, None) => AttemptFilter::Hook,
        };
        let (project, hook) = place;
        let scope = call.scope();
        let rows =
            ManageCatalog::webhook_attempts(tx.conn(), scope, project, hook, filter, page).await?;
        Ok(rows.into_iter().map(DeliveryAttempt::from).collect())
    }
}

/// Every Liberty webhook is a document webhook, and the reference
/// answers the single-attempt read for transaction webhooks only
/// (`D:hooks-api`: "document attempts return 404"; oracle row
/// `mgmt-hook-attempt-document`). So, after the pipeline has checked
/// the grant and the target, every attempt is not found, as there.
impl ReadCommand for Attempt {
    fn read(
        self,
        _call: &Call<'_>,
        _tx: &mut ManageTx,
    ) -> impl Future<Output = Result<DeliveryAttempt>> + Send {
        std::future::ready(Err(Error::NotFound(Missing::Webhook)))
    }
}
