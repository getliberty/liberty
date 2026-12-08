//! The live hooks of a project, one hook, and the row lock a delete
//! confirmation is bound to.

use liberty_core::{ProjectId, WebhookId};
use sqlx::PgConnection;

use super::{HookRecord, WebhookRow};
use crate::error::StoreError;
use crate::manage::scope::{ManageCatalog, TenantScope};

impl ManageCatalog {
    /// The live hooks of `project`, oldest first;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold it.
    /// O(k) over the project's live hooks (`webhooks_live_name`).
    pub async fn webhooks(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Vec<WebhookRow>, StoreError> {
        Self::live_webhooks(conn, scope, project, None).await
    }

    /// Live hook `id` of `project`; `None` when the project has no such
    /// hook; [`StoreError::ProjectNotFound`] when the scope does not hold
    /// the project.
    pub async fn webhook(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &WebhookId,
    ) -> Result<Option<WebhookRow>, StoreError> {
        let rows = Self::live_webhooks(conn, scope, project, Some(id)).await?;
        Ok(rows.into_iter().next())
    }

    /// The one read of both: every live hook of `project`, or only `id`.
    async fn live_webhooks(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: Option<&WebhookId>,
    ) -> Result<Vec<WebhookRow>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let rows = sqlx::query_as!(
            HookRecord,
            r#"SELECT w.webhook_id, w.project_id, w.dataset_name, w.name, w.description,
                      w.url, w.http_method, w.api_version, w.rule AS "rule!: serde_json::Value",
                      w.include_drafts, w.include_all_versions, w.headers_sealed,
                      (w.secret_sealed IS NOT NULL) AS "has_secret!", w.is_disabled,
                      w.created_by, w.created_at, w.updated_at
               FROM public.projects p
               JOIN public.webhooks w ON w.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2 AND w.deleted_at IS NULL
                 AND ($3::text IS NULL OR w.webhook_id = $3)
               ORDER BY w.created_at, w.webhook_id"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
            id.map(WebhookId::as_str),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter().map(WebhookRow::try_from).collect()
    }

    /// Locks live hook `id` of `project` until the transaction ends (the
    /// project row first: the module's lock order; the hook
    /// `FOR NO KEY UPDATE`, which the delivery workers' message and attempt
    /// inserts, sharing its key through their foreign keys, do not wait
    /// on) and returns when it was
    /// created, in Unix microseconds: the identity a change or delete is
    /// bound to. `None` when the project has no such live hook;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold it.
    pub async fn lock_webhook(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &WebhookId,
    ) -> Result<Option<i64>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM w.created_at) * 1000000)::bigint AS "micros!"
               FROM public.projects p
               JOIN public.webhooks w ON w.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND w.webhook_id = $3 AND w.deleted_at IS NULL
               FOR KEY SHARE OF p FOR NO KEY UPDATE OF w"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
            id.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }
}
