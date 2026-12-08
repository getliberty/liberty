//! Creating, changing and deleting a hook. A live hook's name is unique in
//! its project ignoring case (`webhooks_live_name`): a clash is
//! [`StoreError::WebhookNameExists`], refused in a savepoint so the
//! caller's transaction stays usable.

use std::fmt;

use liberty_core::{ApiVersion, Clock as _, DatasetSelector, ProjectId, WebhookId};
use sqlx::{Connection, PgConnection};

use super::keys::settle_sealed;
use super::{HookRecord, WebhookRow};
use crate::clock::SystemClock;
use crate::error::StoreError;
use crate::manage::savepoint::Refusal;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// A sealed column of a write: kept as stored, or replaced (`None`
/// clears it). A new hook stores nothing for [`SealedChange::Keep`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SealedChange<'a> {
    /// Leave the column as it is.
    Keep,
    /// Store these sealed bytes, or clear the column.
    Set(Option<&'a [u8]>),
}

/// The settings a hook is created or changed with: every field is
/// written. The sealed columns follow their [`SealedChange`].
#[derive(Clone, Copy)]
pub struct WebhookSettings<'a> {
    /// Its name; unique among the project's live hooks, ignoring case.
    pub name: &'a str,
    /// Its description.
    pub description: Option<&'a str>,
    /// The dataset it listens to, or `*`.
    pub dataset: &'a DatasetSelector,
    /// The delivery URL.
    pub url: &'a str,
    /// The delivery method (the `webhooks.http_method` CHECK's set).
    pub http_method: &'a str,
    /// The API version of its filter and projection.
    pub api_version: ApiVersion,
    /// `{on, filter, projection}`.
    pub rule: &'a serde_json::Value,
    /// Whether drafts fire it.
    pub include_drafts: bool,
    /// Whether release versions fire it.
    pub include_all_versions: bool,
    /// Whether its owner disabled it.
    pub is_disabled: bool,
    /// The sealed custom headers.
    pub headers: SealedChange<'a>,
    /// The sealed signing secret.
    pub secret: SealedChange<'a>,
}

/// Never prints the URL or the sealed bytes.
impl fmt::Debug for WebhookSettings<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSettings")
            .field("name", &self.name)
            .field("dataset", &self.dataset)
            .field("http_method", &self.http_method)
            .field("api_version", &self.api_version)
            .finish_non_exhaustive()
    }
}

impl SealedChange<'_> {
    /// `(keep, value)`: the two parameters of the write's `CASE`.
    fn params(self) -> (bool, Option<Vec<u8>>) {
        match self {
            Self::Keep => (true, None),
            Self::Set(bytes) => (false, bytes.map(<[u8]>::to_vec)),
        }
    }
}

impl ManageCatalog {
    /// Creates hook `id` in `project` with `settings`, by `created_by`,
    /// created as of this statement (`SystemClock`, not the transaction's
    /// start or PostgreSQL's clock: `Store::commit` stamps
    /// `txn_index.committed_at` with `SystemClock`, and the delivery worker
    /// fires a hook for what commits at or after its `created_at`, so both
    /// must read the same clock and the time the create transaction was open
    /// before this statement must not count); [`StoreError::WebhookNameExists`]
    /// when a live hook of the project has the name (ignoring case),
    /// [`StoreError::ProjectNotFound`] when the scope does not hold the project
    /// or it was deleted since.
    pub async fn create_webhook(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &WebhookId,
        settings: WebhookSettings<'_>,
        created_by: &str,
    ) -> Result<WebhookRow, StoreError> {
        let (_, headers) = settings.headers.params();
        let (_, secret) = settings.secret.params();
        let created_at = SystemClock.timestamp()?.to_offset_date_time();
        let outcome = run_webhook_write(conn, scope, project, async |tx, projects| {
            sqlx::query_as!(
                HookRecord,
                r#"WITH target AS (
                     SELECT p.project_id FROM public.projects p
                     WHERE p.project_id = ANY($1) AND p.project_id = $2
                     FOR KEY SHARE
                   )
                   INSERT INTO public.webhooks AS w (
                     webhook_id, project_id, dataset_name, name, description, url, http_method,
                     api_version, rule, include_drafts, include_all_versions, headers_sealed,
                     secret_sealed, is_disabled, created_by, created_at, updated_at
                   )
                   SELECT $3, target.project_id, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                          $15, $16, $17, $17
                   FROM target
                   RETURNING w.webhook_id, w.project_id, w.dataset_name, w.name, w.description,
                             w.url, w.http_method, w.api_version,
                             w.rule AS "rule!: serde_json::Value", w.include_drafts,
                             w.include_all_versions, w.headers_sealed,
                             (w.secret_sealed IS NOT NULL) AS "has_secret!", w.is_disabled,
                             w.created_by, w.created_at, w.updated_at"#,
                projects as &[&str],
                project.as_ref(),
                id.as_str(),
                settings.dataset.to_string(),
                settings.name,
                settings.description,
                settings.url,
                settings.http_method,
                settings.api_version.to_string(),
                settings.rule,
                settings.include_drafts,
                settings.include_all_versions,
                headers,
                secret,
                settings.is_disabled,
                created_by,
                created_at,
            )
            .fetch_optional(tx)
            .await
        })
        .await?;
        outcome.ok_or(StoreError::ProjectNotFound)
    }

    /// Writes `settings` to live hook `id` of `project` (lock it first
    /// with [`ManageCatalog::lock_webhook`]); `None` when the project has
    /// no such live hook; [`StoreError::WebhookNameExists`] when another
    /// live hook of the project has the new name.
    pub async fn update_webhook(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &WebhookId,
        settings: WebhookSettings<'_>,
    ) -> Result<Option<WebhookRow>, StoreError> {
        let (keep_headers, headers) = settings.headers.params();
        let (keep_secret, secret) = settings.secret.params();
        run_webhook_write(conn, scope, project, async |tx, projects| {
            sqlx::query_as!(
                HookRecord,
                r#"UPDATE public.webhooks w SET
                     dataset_name = $4, name = $5, description = $6, url = $7, http_method = $8,
                     api_version = $9, rule = $10, include_drafts = $11, include_all_versions = $12,
                     headers_sealed = CASE WHEN $13 THEN w.headers_sealed ELSE $14 END,
                     secret_sealed = CASE WHEN $15 THEN w.secret_sealed ELSE $16 END,
                     is_disabled = $17, updated_at = now()
                   FROM public.projects p
                   WHERE p.project_id = ANY($1) AND p.project_id = $2
                     AND w.project_id = p.project_id AND w.webhook_id = $3 AND w.deleted_at IS NULL
                   RETURNING w.webhook_id, w.project_id, w.dataset_name, w.name, w.description,
                             w.url, w.http_method, w.api_version,
                             w.rule AS "rule!: serde_json::Value", w.include_drafts,
                             w.include_all_versions, w.headers_sealed,
                             (w.secret_sealed IS NOT NULL) AS "has_secret!", w.is_disabled,
                             w.created_by, w.created_at, w.updated_at"#,
                projects as &[&str],
                project.as_ref(),
                id.as_str(),
                settings.dataset.to_string(),
                settings.name,
                settings.description,
                settings.url,
                settings.http_method,
                settings.api_version.to_string(),
                settings.rule,
                settings.include_drafts,
                settings.include_all_versions,
                keep_headers,
                headers,
                keep_secret,
                secret,
                settings.is_disabled,
            )
            .fetch_optional(tx)
            .await
        })
        .await
    }

    /// Deletes live hook `id` of `project`: it stops being listed or
    /// delivered, keeps its row with `deleted_at`, and loses its sealed
    /// secret and headers in this statement. Whether one was deleted.
    pub async fn delete_webhook(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &WebhookId,
    ) -> Result<bool, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let deleted = sqlx::query!(
            "UPDATE public.webhooks w
             SET deleted_at = now(), updated_at = now(), secret_sealed = NULL,
                 headers_sealed = NULL
             FROM public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND w.project_id = p.project_id AND w.webhook_id = $3 AND w.deleted_at IS NULL",
            &scope.project_ids() as &[&str],
            project.as_ref(),
            id.as_str(),
        )
        .execute(conn)
        .await?;
        Ok(deleted.rows_affected() == 1)
    }
}

/// Checks `project` is in `scope`, runs a webhook `INSERT`/`UPDATE` inside a
/// savepoint, and maps sealed/unique/FK refusals into [`StoreError`].
async fn run_webhook_write(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    op: impl AsyncFnOnce(&mut PgConnection, &[&str]) -> Result<Option<HookRecord>, sqlx::Error>,
) -> Result<Option<WebhookRow>, StoreError> {
    scope.project(project).ok_or(StoreError::ProjectNotFound)?;
    let projects = scope.project_ids();
    let mut savepoint = conn.begin().await?;
    let outcome = op(&mut savepoint, &projects).await;
    match settle_sealed(savepoint, outcome).await? {
        Ok(row) => row.map(WebhookRow::try_from).transpose(),
        Err(Refusal::ParentGone) => Err(StoreError::ProjectNotFound),
        Err(Refusal::Taken(_)) => Err(StoreError::WebhookNameExists),
    }
}
