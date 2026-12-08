//! A hook as stored, and the record its statements read.

use std::fmt;

use liberty_core::{ApiVersion, DatasetSelector, ProjectId, Timestamp, WebhookId};
use time::OffsetDateTime;

use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;

/// A live webhook as stored; never its secret.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookRow {
    /// Its id.
    pub id: WebhookId,
    /// Its project.
    pub project: ProjectId,
    /// The settings it was last written with; `secret` is never read back.
    pub settings: StoredSettings,
    /// Whether it signs its deliveries.
    pub has_secret: bool,
    /// Who created it (`webhooks.created_by`).
    pub created_by: String,
    /// When it was created.
    pub created_at: Timestamp,
    /// When it was last changed.
    pub updated_at: Timestamp,
}

/// A hook's settings as read.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredSettings {
    /// Its name.
    pub name: String,
    /// Its description.
    pub description: Option<String>,
    /// The dataset it listens to, or `*`.
    pub dataset: DatasetSelector,
    /// The delivery URL.
    pub url: String,
    /// The delivery method.
    pub http_method: String,
    /// The API version of its filter and projection.
    pub api_version: ApiVersion,
    /// `{on, filter, projection}`, as written.
    pub rule: serde_json::Value,
    /// Whether drafts fire it.
    pub include_drafts: bool,
    /// Whether release versions fire it.
    pub include_all_versions: bool,
    /// The custom headers, sealed.
    pub headers_sealed: Option<Vec<u8>>,
    /// Whether its owner disabled it.
    pub is_disabled: bool,
}

/// Never prints the URL (it may carry credentials) or the sealed headers.
impl fmt::Debug for WebhookRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookRow")
            .field("id", &self.id)
            .field("project", &self.project)
            .field("name", &self.settings.name)
            .field("dataset", &self.settings.dataset)
            .field("has_secret", &self.has_secret)
            .field("has_headers", &self.settings.headers_sealed.is_some())
            .finish_non_exhaustive()
    }
}

/// A `webhooks` row as read.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the table's independent boolean columns, as sqlx decodes them"
)]
pub(super) struct HookRecord {
    pub(super) webhook_id: String,
    pub(super) project_id: String,
    pub(super) dataset_name: String,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) url: String,
    pub(super) http_method: String,
    pub(super) api_version: String,
    pub(super) rule: serde_json::Value,
    pub(super) include_drafts: bool,
    pub(super) include_all_versions: bool,
    pub(super) headers_sealed: Option<Vec<u8>>,
    pub(super) has_secret: bool,
    pub(super) is_disabled: bool,
    pub(super) created_by: String,
    pub(super) created_at: OffsetDateTime,
    pub(super) updated_at: OffsetDateTime,
}

impl TryFrom<HookRecord> for WebhookRow {
    type Error = StoreError;

    fn try_from(row: HookRecord) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("webhooks.webhook_id", row.webhook_id)?,
            project: decode("webhooks.project_id", row.project_id)?,
            settings: StoredSettings {
                name: row.name,
                description: row.description,
                dataset: decode("webhooks.dataset_name", row.dataset_name)?,
                url: row.url,
                http_method: row.http_method,
                api_version: decode("webhooks.api_version", row.api_version)?,
                rule: row.rule,
                include_drafts: row.include_drafts,
                include_all_versions: row.include_all_versions,
                headers_sealed: row.headers_sealed,
                is_disabled: row.is_disabled,
            },
            has_secret: row.has_secret,
            created_by: row.created_by,
            created_at: timestamp("webhooks.created_at", row.created_at)?,
            updated_at: timestamp("webhooks.updated_at", row.updated_at)?,
        })
    }
}
