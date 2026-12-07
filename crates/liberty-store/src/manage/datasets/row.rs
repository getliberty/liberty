//! Dataset row conversion, shared `FOR SHARE` row locking, and
//! savepoint-guarded row creation shared across dataset management modules.

use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId};
use sqlx::{Connection as _, PgConnection};
use time::OffsetDateTime;

use crate::catalog::{DatasetRow, decode};
use crate::error::StoreError;
use crate::manage::TenantScope;
use crate::manage::savepoint::{Refusal, settle};

/// A `datasets` row as read.
pub(super) struct StoredDataset {
    pub(super) name: String,
    pub(super) acl_mode: String,
    pub(super) description: Option<String>,
    pub(super) created_by: String,
    pub(super) created_at: OffsetDateTime,
}

impl TryFrom<StoredDataset> for DatasetRow {
    type Error = StoreError;

    fn try_from(row: StoredDataset) -> Result<Self, StoreError> {
        Ok(Self {
            name: decode("datasets.name", row.name)?,
            acl_mode: decode("datasets.acl_mode", row.acl_mode)?,
            description: row.description,
            created_by: row.created_by,
            created_at: row.created_at,
        })
    }
}

/// Inserts a new live dataset row inside a savepoint so a name collision
/// (`DatasetExists`) or missing project (`ProjectNotFound`) leaves the caller's
/// transaction usable. Shared by `create_dataset` and `fork_dataset`.
pub(super) async fn insert_dataset_row(
    conn: &mut PgConnection,
    projects: &[&str],
    dataset: &DatasetScope,
    acl: AclMode,
    asset_access: &str,
    description: Option<&str>,
    created_by: &str,
) -> Result<(i32, DatasetRow), StoreError> {
    let mut savepoint = conn.begin().await?;
    let created = sqlx::query!(
        "INSERT INTO public.datasets (project_id, name, acl_mode, asset_access, description, created_by)
         SELECT p.project_id, $3, $4, $5, $6, $7 FROM public.projects p
         WHERE p.project_id = ANY($1) AND p.project_id = $2
         RETURNING dataset_id, name, acl_mode, description, created_by, created_at",
        projects as &[&str],
        dataset.project.as_ref(),
        dataset.dataset.as_str(),
        acl.as_str(),
        asset_access,
        description,
        created_by,
    )
    .fetch_optional(&mut *savepoint)
    .await;
    let row = match settle(savepoint, created).await? {
        Ok(Some(row)) => row,
        Ok(None) | Err(Refusal::ParentGone) => return Err(StoreError::ProjectNotFound),
        Err(Refusal::Taken(_)) => return Err(StoreError::DatasetExists(dataset.clone())),
    };
    let dataset_row = StoredDataset {
        name: row.name,
        acl_mode: row.acl_mode,
        description: row.description,
        created_by: row.created_by,
        created_at: row.created_at,
    }
    .try_into()?;
    Ok((row.dataset_id, dataset_row))
}

/// Live dataset metadata returned by [`lock_live_dataset_share`].
pub(super) struct LockedDataset {
    pub(super) dataset_id: i32,
    pub(super) acl_mode: String,
    pub(super) asset_access: String,
}

/// Step 0 lock (`FOR SHARE OF d`) on one live dataset row in `scope`,
/// serializing against concurrent `dataset.delete` and `dataset.edit`.
/// Shared by `fork_dataset` and `mirror` (`lock_mirror`, `promote_mirror`).
pub(super) async fn lock_live_dataset_share(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    dataset: &DatasetName,
) -> Result<Option<LockedDataset>, StoreError> {
    scope.project(project).ok_or(StoreError::ProjectNotFound)?;
    let row = sqlx::query_as!(
        LockedDataset,
        r#"SELECT d.dataset_id AS "dataset_id!", d.acl_mode AS "acl_mode!", d.asset_access AS "asset_access!"
           FROM public.projects p
           JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $3
           WHERE p.project_id = ANY($1) AND p.project_id = $2
           FOR SHARE OF d"#,
        &scope.project_ids() as &[&str],
        project.as_ref(),
        dataset.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

/// Advances `public.webhook_cursors` to `head_seq` for `dataset_id` inside
/// `scope` when any live project webhook applies (`'*'` or the dataset's name),
/// preventing baseline-copied or promoted documents from triggering a webhook
/// storm. Shared by `fork_dataset` and `promote_mirror`.
pub(super) async fn advance_dataset_webhook_cursor(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    dataset_id: i32,
    head_seq: i64,
) -> Result<(), StoreError> {
    if head_seq <= 0 {
        return Ok(());
    }
    sqlx::query!(
        r#"INSERT INTO public.webhook_cursors (dataset_id, seq, updated_at)
           SELECT d.dataset_id, $4::bigint, now()
           FROM public.projects p
           JOIN public.live_datasets d
             ON d.project_id = p.project_id AND d.dataset_id = $3
           WHERE p.project_id = ANY($1) AND p.project_id = $2
             AND EXISTS (
               SELECT 1 FROM public.webhooks w
               WHERE w.project_id = p.project_id
                 AND w.deleted_at IS NULL
                 AND w.dataset_name IN ('*', d.name)
             )
           ON CONFLICT (dataset_id) DO UPDATE
             SET seq = GREATEST(public.webhook_cursors.seq, excluded.seq),
                 updated_at = now()"#,
        &scope.project_ids() as &[&str],
        project.as_ref(),
        dataset_id,
        head_seq,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
