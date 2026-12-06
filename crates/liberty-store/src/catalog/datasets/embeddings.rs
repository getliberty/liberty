//! Per-dataset embeddings settings (`public.dataset_embeddings`, migration
//! `0100_dataset_embeddings.sql`; Plan-Task: CS3).

use std::fmt;
use std::str::FromStr;

use liberty_core::{DatasetScope, Limits};
use sqlx::{Acquire as _, PgConnection};

use crate::catalog::{Catalog, decode};
use crate::error::StoreError;

/// Desired embeddings settings for dataset creation or update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingsInput<'a> {
    /// Embeddings disabled (any caller-supplied projection is dropped).
    Disabled,
    /// Embeddings enabled with an optional GROQ projection string.
    Enabled {
        /// Optional GROQ projection text (bounded by
        /// `Limits::DEFAULT.settings.max_value_bytes`).
        projection: Option<&'a str>,
    },
}

impl<'a> EmbeddingsInput<'a> {
    /// The settings a caller asks for: `enabled`, with `projection` while
    /// enabled. A projection longer than
    /// `Limits::DEFAULT.settings.max_value_bytes` is refused whether or not
    /// it would be kept: the one bound every front end applies.
    pub fn new(enabled: bool, projection: Option<&'a str>) -> Result<Self, ProjectionTooLong> {
        let max_bytes = Limits::DEFAULT.settings.max_value_bytes;
        if projection.is_some_and(|text| text.len() > max_bytes) {
            return Err(ProjectionTooLong { max_bytes });
        }
        Ok(if enabled {
            Self::Enabled { projection }
        } else {
            Self::Disabled
        })
    }
}

/// An embeddings projection over its byte bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("embeddings projection exceeds {max_bytes} bytes")]
pub struct ProjectionTooLong {
    /// The bound, in bytes.
    pub max_bytes: usize,
}

/// Stored embeddings index status (`public.dataset_embeddings.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoredEmbeddingsStatus {
    /// Embeddings are disabled.
    Disabled,
    /// Enabled on dataset creation (oracle fixture `dataset-create-delete`).
    Ready,
    /// Enabled or updated via `PUT .../settings/embeddings` (oracle fixture
    /// `embeddings-settings`).
    Updating,
}

impl StoredEmbeddingsStatus {
    /// The database spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Ready => "ready",
            Self::Updating => "updating",
        }
    }
}

impl fmt::Display for StoredEmbeddingsStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A stored embeddings status other than `disabled`, `ready` or `updating`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown embeddings status {0:?}")]
pub struct StoredEmbeddingsStatusError(pub String);

impl FromStr for StoredEmbeddingsStatus {
    type Err = StoredEmbeddingsStatusError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "disabled" => Ok(Self::Disabled),
            "ready" => Ok(Self::Ready),
            "updating" => Ok(Self::Updating),
            other => Err(StoredEmbeddingsStatusError(other.to_owned())),
        }
    }
}

/// Per-dataset embeddings settings stored in `public.dataset_embeddings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEmbeddingsSettings {
    /// Whether embeddings are enabled for the dataset.
    pub enabled: bool,
    /// Optional GROQ projection stored while enabled.
    pub projection: Option<String>,
    /// Current embeddings status.
    pub status: StoredEmbeddingsStatus,
}

impl StoredEmbeddingsSettings {
    /// Default settings when a dataset has no embeddings row.
    pub const DISABLED: Self = Self {
        enabled: false,
        projection: None,
        status: StoredEmbeddingsStatus::Disabled,
    };
}

impl Catalog {
    /// The stored embeddings settings of `scope` (`DISABLED` when no row
    /// exists); [`StoreError::ProjectNotFound`] or
    /// [`StoreError::DatasetNotFound`] when absent.
    pub async fn embeddings_settings(
        &self,
        scope: &DatasetScope,
    ) -> Result<StoredEmbeddingsSettings, StoreError> {
        let row = sqlx::query!(
            r#"SELECT d.dataset_id AS "dataset_id?",
                      e.enabled AS "enabled?",
                      e.projection AS "projection?",
                      e.status AS "status?"
               FROM public.projects p
               LEFT JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $2
               LEFT JOIN public.dataset_embeddings e ON e.dataset_id = d.dataset_id
               WHERE p.project_id = $1"#,
            scope.project.as_str(),
            scope.dataset.as_str(),
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::ProjectNotFound)?;
        if row.dataset_id.is_none() {
            return Err(StoreError::DatasetNotFound(scope.clone()));
        }
        let (Some(enabled), Some(status)) = (row.enabled, row.status) else {
            return Ok(StoredEmbeddingsSettings::DISABLED);
        };
        Ok(StoredEmbeddingsSettings {
            enabled,
            projection: row.projection,
            status: decode("dataset_embeddings.status", status)?,
        })
    }

    /// Updates a live dataset's embeddings settings (`Disabled` clears the
    /// stored row and drops any projection; `Enabled` stores the optional
    /// projection with `status = 'updating'`).
    ///
    /// Takes `FOR SHARE` on the `public.live_datasets` row inside the
    /// transaction so a concurrent `DELETE /datasets/{name}` + MD4 purge
    /// cannot tombstone or remove the row mid-update (no 23503 FK violation).
    pub async fn set_embeddings_settings(
        &self,
        scope: &DatasetScope,
        embeddings: EmbeddingsInput<'_>,
    ) -> Result<(), StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let dataset_id = lock_live_dataset_for_share(&mut tx, scope).await?;
        match embeddings {
            EmbeddingsInput::Enabled { projection } => {
                sqlx::query!(
                    "INSERT INTO public.dataset_embeddings (dataset_id, enabled, projection, status, updated_at)
                     VALUES ($1, true, $2, 'updating', now())
                     ON CONFLICT (dataset_id) DO UPDATE
                       SET enabled = true,
                           projection = EXCLUDED.projection,
                           status = 'updating',
                           updated_at = now()",
                    dataset_id,
                    projection,
                )
                .execute(&mut *tx)
                .await?;
            }
            EmbeddingsInput::Disabled => {
                sqlx::query!(
                    "DELETE FROM public.dataset_embeddings WHERE dataset_id = $1",
                    dataset_id,
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}

/// Locks the live dataset row `FOR SHARE` so concurrent dataset deletion waits
/// until this transaction commits; distinguishes missing project vs missing
/// dataset on miss.
async fn lock_live_dataset_for_share(
    conn: &mut PgConnection,
    scope: &DatasetScope,
) -> Result<i32, StoreError> {
    if let Some(id) = sqlx::query_scalar!(
        r#"SELECT dataset_id AS "dataset_id!"
           FROM public.live_datasets
           WHERE project_id = $1 AND name = $2
           FOR SHARE"#,
        scope.project.as_str(),
        scope.dataset.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(id);
    }
    let project_exists = sqlx::query_scalar!(
        "SELECT 1 FROM public.projects WHERE project_id = $1",
        scope.project.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?
    .is_some();
    if project_exists {
        Err(StoreError::DatasetNotFound(scope.clone()))
    } else {
        Err(StoreError::ProjectNotFound)
    }
}
