//! CLI workspace manifests. The live dataset row pins one incarnation.
//! Writers serialize on that row before checking the bounded collection,
//! so concurrent deploys cannot bypass its limits or overwrite a different
//! workspace after ID normalization. Human review: tenancy and transactions.

use liberty_core::{DatasetScope, DocumentId, ManagementLimits};
use sqlx::{Connection as _, PgConnection};
use time::OffsetDateTime;

use crate::catalog::Catalog;
use crate::error::StoreError;
use crate::manage::ManageCatalog;

/// A workspace's manifest at its default or tagged ID.
#[derive(Debug)]
pub struct WorkspaceManifest {
    /// Normalized workspace and optional tag, in the schema ID namespace.
    pub id: DocumentId,
    /// Original workspace name, preserved even when normalized in the ID.
    pub name: String,
    /// The Studio display title.
    pub title: Option<String>,
    /// An independent deployment of the same workspace.
    pub tag: Option<String>,
    /// Manifest format version.
    pub version: String,
    /// Original JSON array of types in declaration order.
    pub schema: String,
}

/// A successful deployment or a refusal leaving the collection unchanged.
#[derive(Debug, PartialEq, Eq)]
pub enum ManifestDeployment {
    /// Persisted, including idempotent repeats.
    Applied,
    /// Another workspace owns this normalized ID.
    NameCollision,
    /// The dataset's manifest count or byte budget would be exceeded.
    CapacityExceeded,
}

impl Catalog {
    /// The whole collection or one matching entry, ordered by unique ID.
    pub async fn workspace_manifests(
        &self,
        scope: &DatasetScope,
        id: Option<&DocumentId>,
    ) -> Result<Vec<(WorkspaceManifest, OffsetDateTime)>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::workspace_manifests_in(&mut conn, scope, id).await
    }

    /// Replace a manifest in one transaction. Work is O(n) per deployment
    /// for the bounded quota scan, then one indexed upsert.
    pub async fn deploy_manifest(
        &self,
        scope: &DatasetScope,
        input: &WorkspaceManifest,
    ) -> Result<ManifestDeployment, StoreError> {
        let mut conn = self.pool.acquire().await?;
        // The quota query must see the previous lock holder's commit even
        // if the database defaults to REPEATABLE READ.
        let mut tx = conn
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let dataset = lock_dataset(&mut tx, scope).await?;
        let id = input.id.to_string();
        let other = sqlx::query!(
            r#"SELECT count(*) AS "entries!",
                      coalesce(sum(octet_length(manifest::text) + coalesce(octet_length(title), 0)), 0) AS "bytes!"
               FROM public.workspace_schemas s
               WHERE dataset_id = $1 AND schema_id <> $2"#,
            dataset, id
        ).fetch_one(&mut *tx).await?;
        let incoming = input.schema.len() + input.title.as_ref().map_or(0, String::len);
        if other.entries >= ManagementLimits::MAX_WORKSPACE_SCHEMAS
            || other.bytes.saturating_add_unsigned(incoming as u64)
                > ManagementLimits::MAX_SCHEMA_BYTES
        {
            tx.rollback().await?;
            return Ok(ManifestDeployment::CapacityExceeded);
        }
        let result = sqlx::query!(
            "INSERT INTO public.workspace_schemas
                (dataset_id, schema_id, workspace_name, title, tag, version, manifest)
             VALUES ($1, $2, $3, $4, $5, $6, $7::text::json)
             ON CONFLICT (dataset_id, schema_id) DO UPDATE SET
                 title = EXCLUDED.title, version = EXCLUDED.version, manifest = EXCLUDED.manifest
             WHERE workspace_schemas.workspace_name = EXCLUDED.workspace_name",
            dataset,
            id,
            input.name,
            input.title,
            input.tag,
            input.version,
            input.schema
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(if result.rows_affected() == 0 {
            ManifestDeployment::NameCollision
        } else {
            ManifestDeployment::Applied
        })
    }

    /// Remove only the named deployment from the current dataset.
    pub async fn remove_manifest(
        &self,
        scope: &DatasetScope,
        id: &DocumentId,
    ) -> Result<bool, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let dataset = lock_dataset(&mut tx, scope).await?;
        let result = sqlx::query!(
            "DELETE FROM public.workspace_schemas WHERE dataset_id = $1 AND schema_id = $2",
            dataset,
            id.to_string()
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }
}

/// A lock at tier zero. Under READ COMMITTED the next statement sees
/// changes from a concurrent deployment that held this row first.
async fn lock_dataset(conn: &mut PgConnection, scope: &DatasetScope) -> Result<i32, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT dataset_id AS "dataset_id!" FROM public.live_datasets
           WHERE project_id = $1 AND name = $2 FOR NO KEY UPDATE"#,
        scope.project.as_str(),
        scope.dataset.as_str()
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| StoreError::DatasetNotFound(scope.clone()))
}
