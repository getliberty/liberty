//! The hooks a dataset's changes are evaluated against (every live hook of
//! its project that names it or `*`, disabled ones included: a pass skips
//! them, so the cursor moves past what they missed), and one hook a claimed
//! message is sent for, and the networks it may reach.

use liberty_core::{DatasetName, ProjectId, WebhookId};

use super::super::HookRecord;
use super::{DeliveryHook, WebhookOutbox};
use crate::error::StoreError;
use crate::manage::scope::ManageCatalog;

impl WebhookOutbox {
    /// The live hooks of `project` that listen to `dataset` (by name or
    /// `*`), oldest first, each with its sealed secret. O(the project's
    /// live hooks) (`webhooks_live_name`).
    pub async fn hooks_of(
        &self,
        project: &ProjectId,
        dataset: &DatasetName,
    ) -> Result<Vec<DeliveryHook>, StoreError> {
        self.read(Some((project, dataset)), None).await
    }

    /// Hook `id`, unless it was deleted (disabled included). One primary
    /// key probe.
    pub async fn hook(&self, id: &WebhookId) -> Result<Option<DeliveryHook>, StoreError> {
        Ok(self.read(None, Some(id)).await?.pop())
    }

    /// The networks webhooks may reach although they are not public, as
    /// CIDR text (`ManageCatalog::webhook_networks`, on this pool).
    pub async fn allowed_networks(&self) -> Result<Vec<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::webhook_networks(&mut conn).await
    }

    /// The one read of both.
    async fn read(
        &self,
        of: Option<(&ProjectId, &DatasetName)>,
        id: Option<&WebhookId>,
    ) -> Result<Vec<DeliveryHook>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT w.webhook_id, w.project_id, w.dataset_name, w.name, w.description,
                      w.url, w.http_method, w.api_version, w.rule AS "rule!: serde_json::Value",
                      w.include_drafts, w.include_all_versions, w.headers_sealed,
                      w.secret_sealed, w.is_disabled, w.created_by, w.created_at, w.updated_at
               FROM public.webhooks w
               WHERE w.deleted_at IS NULL
                 AND ($1::text IS NULL OR w.project_id = $1)
                 AND ($2::text IS NULL OR w.dataset_name = $2 OR w.dataset_name = '*')
                 AND ($3::text IS NULL OR w.webhook_id = $3)
               ORDER BY w.created_at, w.webhook_id"#,
            of.map(|(project, _)| project.as_ref()),
            of.map(|(_, dataset)| dataset.as_str()),
            id.map(WebhookId::as_str),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let secret_sealed = row.secret_sealed;
                let record = HookRecord {
                    webhook_id: row.webhook_id,
                    project_id: row.project_id,
                    dataset_name: row.dataset_name,
                    name: row.name,
                    description: row.description,
                    url: row.url,
                    http_method: row.http_method,
                    api_version: row.api_version,
                    rule: row.rule,
                    include_drafts: row.include_drafts,
                    include_all_versions: row.include_all_versions,
                    headers_sealed: row.headers_sealed,
                    has_secret: secret_sealed.is_some(),
                    is_disabled: row.is_disabled,
                    created_by: row.created_by,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                };
                Ok(DeliveryHook {
                    row: record.try_into()?,
                    secret_sealed,
                })
            })
            .collect()
    }
}
