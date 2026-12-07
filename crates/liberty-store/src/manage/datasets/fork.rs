//! Instant dataset forking and time-travel cloning (`ManageCatalog::fork_dataset`).
//! - **Lock order (`crate::locks`):** Step 0 `FOR SHARE OF d` on the source
//!   `live_datasets` row (blocks concurrent `dataset.delete`/`dataset.edit`),
//!   then Step 2 Tier 1 `(Dataset, source_id)` Shared, and for time-travel
//!   Step 3 Tier 2 `(Sequencer, source_id)` Shared.
//! - **Mirror guard:** refuses forking a mirrored dataset in `bootstrapping`
//!   or `failed` state; healthy `streaming`/`paused` replicas fork into a
//!   normal writable non-mirrored dataset.
//! - **Baseline log & webhooks:** every copied document batch stamps `_rev` to
//!   a freshly minted `txn_id`, writes creation-from-null `txn_log`, `txn_index`,
//!   and `txn_pending` rows, sequences `target_id` synchronously in-tx (so
//!   retention squashing, `lastRevision`, and chained time-travel forks work
//!   immediately upon commit), and initializes `webhook_cursors` to `target_id`'s
//!   head `seq` when any live project webhook applies (`*` or target name) so
//!   forking never triggers a webhook storm.
//! - **Security:** single-project `p.project_id = ANY($1)` on every query;
//!   inherits `acl_mode` (when `None`) and `asset_access`.
//!   Human review: tenant scope, lock order, ACL inheritance.

mod assets;
mod batch;
mod head;
mod time_travel;

use liberty_core::{
    AclMode, Clock as _, DatasetName, DatasetScope, ProjectId, Timestamp, TransactionId,
};
use sqlx::PgConnection;

use super::row::{LockedDataset, insert_dataset_row, lock_live_dataset_share};
use crate::catalog::{DatasetRow, decode};
use crate::clock::SystemClock;
use crate::error::StoreError;
use crate::locks::{self, LockClass, LockMode};
use crate::manage::scope::{ManageCatalog, TenantScope};
use crate::mirror::MirrorStatus;

use self::assets::renew_asset_claims;
use self::batch::BatchWrite;
use self::head::{copy_head_documents, finalize_fork_log};

/// Historical point to fork a dataset from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkPoint {
    /// Every document as its newest sequenced write committed at or before this
    /// instant (inclusive) left it.
    Time(Timestamp),
    /// Every document as it stood right after this sequenced transaction.
    Revision(TransactionId),
}

/// Parameters for [`ManageCatalog::fork_dataset`].
#[derive(Debug, Clone)]
pub struct ForkDataset<'a> {
    /// The project containing both source and target datasets.
    pub project: &'a ProjectId,
    /// Existing live source dataset name.
    pub source: &'a DatasetName,
    /// New target dataset name (must differ from `source` and be free).
    pub target: &'a DatasetName,
    /// Target ACL mode; `None` inherits the source dataset's `acl_mode`.
    pub acl: Option<AclMode>,
    /// Optional description for the new target dataset.
    pub description: Option<&'a str>,
    /// Optional time-travel point (`None` forks instantly from HEAD).
    pub at: Option<&'a ForkPoint>,
    /// Audit actor id recorded as `datasets.created_by`.
    pub created_by: &'a str,
}

/// Result of [`ManageCatalog::fork_dataset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkedDataset {
    /// Internal `datasets.dataset_id` of the new target dataset.
    pub dataset_id: i32,
    /// The newly created target dataset row.
    pub dataset: DatasetRow,
    /// Live documents copied or reconstructed into the target dataset.
    pub documents_copied: u64,
    /// Asset documents (`sanity.imageAsset` / `sanity.fileAsset`) linked in the target.
    pub assets_linked: u64,
    /// Resolved sequenced log position when forked via time travel; `None` for HEAD forks.
    pub source_seq: Option<u64>,
}

struct SourceMeta {
    dataset_id: i32,
    acl_mode: AclMode,
    asset_access: String,
}

impl ManageCatalog {
    /// Returns the ACL mode of a live dataset in `scope`, or
    /// [`StoreError::DatasetNotFound`] / [`StoreError::ProjectNotFound`] when
    /// missing or outside `scope`.
    pub async fn dataset_acl(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
    ) -> Result<AclMode, StoreError> {
        let meta = lock_source(conn, scope, &dataset.project, &dataset.dataset).await?;
        Ok(meta.acl_mode)
    }

    /// Forks a live dataset into a new writable dataset within the same project.
    /// Runs atomically inside the caller's `READ COMMITTED` transaction.
    pub async fn fork_dataset(
        conn: &mut PgConnection,
        scope: &TenantScope,
        request: &ForkDataset<'_>,
    ) -> Result<ForkedDataset, StoreError> {
        let target_scope = validate_fork_target(scope, request)?;
        let (source, resolved_point) = prepare_source(conn, scope, request).await?;
        let acl = request.acl.unwrap_or(source.acl_mode);
        let (target_id, dataset) = insert_dataset_row(
            conn,
            &scope.project_ids(),
            &target_scope,
            acl,
            &source.asset_access,
            request.description,
            request.created_by,
        )
        .await?;
        let committed_at = SystemClock.timestamp()?.to_offset_date_time();
        let write = BatchWrite {
            scope,
            project: request.project,
            target_id,
            author: request.created_by,
            committed_at,
        };
        let (documents_copied, assets_linked, source_seq) = copy_documents(
            conn,
            &write,
            request,
            source.dataset_id,
            resolved_point.as_ref(),
        )
        .await?;
        if assets_linked > 0 {
            renew_asset_claims(conn, scope, request.project, target_id).await?;
        }
        if documents_copied > 0 {
            finalize_fork_log(conn, scope, request.project, target_id).await?;
        }
        Ok(ForkedDataset {
            dataset_id: target_id,
            dataset,
            documents_copied,
            assets_linked,
            source_seq,
        })
    }
}

fn validate_fork_target(
    scope: &TenantScope,
    request: &ForkDataset<'_>,
) -> Result<DatasetScope, StoreError> {
    scope
        .project(request.project)
        .ok_or(StoreError::ProjectNotFound)?;
    let target_scope = DatasetScope {
        project: request.project.clone(),
        dataset: request.target.clone(),
    };
    if request.source == request.target {
        return Err(StoreError::DatasetExists(target_scope));
    }
    Ok(target_scope)
}

/// Acquires source locks in global order (Step 0 `FOR SHARE OF d` -> Step 2
/// Tier 1 `Dataset` Shared -> optional Step 3 Tier 2 `Sequencer` Shared),
/// rejects non-forkable mirror states, and resolves any time-travel point.
async fn prepare_source(
    conn: &mut PgConnection,
    scope: &TenantScope,
    request: &ForkDataset<'_>,
) -> Result<(SourceMeta, Option<time_travel::ResolvedPoint>), StoreError> {
    let source = lock_source(conn, scope, request.project, request.source).await?;
    locks::dataset_live_lock(conn, source.dataset_id).await?;
    ensure_source_forkable(
        conn,
        scope,
        request.project,
        request.source,
        source.dataset_id,
    )
    .await?;
    let resolved_point = match request.at {
        Some(point) => {
            locks::take(
                conn,
                LockClass::Sequencer,
                source.dataset_id,
                LockMode::Shared,
            )
            .await?;
            Some(
                time_travel::resolve_point(conn, scope, request.project, source.dataset_id, point)
                    .await?,
            )
        }
        None => None,
    };
    Ok((source, resolved_point))
}

async fn copy_documents(
    conn: &mut PgConnection,
    write: &BatchWrite<'_>,
    request: &ForkDataset<'_>,
    source_id: i32,
    resolved_point: Option<&time_travel::ResolvedPoint>,
) -> Result<(u64, u64, Option<u64>), StoreError> {
    match resolved_point {
        None => {
            let (copied, linked) = copy_head_documents(conn, write, request, source_id).await?;
            Ok((copied, linked, None))
        }
        Some(point) => {
            let counts = time_travel::copy_at_point(conn, write, request, source_id, point).await?;
            Ok((
                counts.documents_copied,
                counts.assets_linked,
                counts.source_seq,
            ))
        }
    }
}

impl TryFrom<LockedDataset> for SourceMeta {
    type Error = StoreError;

    fn try_from(raw: LockedDataset) -> Result<Self, StoreError> {
        Ok(Self {
            dataset_id: raw.dataset_id,
            acl_mode: decode("datasets.acl_mode", raw.acl_mode)?,
            asset_access: raw.asset_access,
        })
    }
}

/// Step 0 lock (`FOR SHARE OF d`) on the source `live_datasets` row before
/// Tier 1 `dataset_live_lock`, serializing against concurrent `dataset.delete`
/// and `dataset.edit`.
async fn lock_source(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    source: &DatasetName,
) -> Result<SourceMeta, StoreError> {
    lock_live_dataset_share(conn, scope, project, source)
        .await?
        .ok_or_else(|| missing_source(project, source))?
        .try_into()
}

async fn ensure_source_forkable(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    source: &DatasetName,
    source_id: i32,
) -> Result<(), StoreError> {
    let state = sqlx::query_scalar!(
        r#"SELECT m.state AS "state!"
           FROM public.projects p
           JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
           JOIN public.mirror_state m ON m.dataset_id = d.dataset_id
           WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
        &scope.project_ids() as &[&str],
        project.as_ref(),
        source_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(raw_state) = state else {
        return Ok(());
    };
    let status: MirrorStatus = decode("mirror_state.state", raw_state)?;
    if matches!(status, MirrorStatus::Bootstrapping | MirrorStatus::Failed) {
        return Err(StoreError::ReadOnlyMirrorReplica(DatasetScope {
            project: project.clone(),
            dataset: source.clone(),
        }));
    }
    Ok(())
}

fn missing_source(project: &ProjectId, source: &DatasetName) -> StoreError {
    StoreError::DatasetNotFound(DatasetScope {
        project: project.clone(),
        dataset: source.clone(),
    })
}
