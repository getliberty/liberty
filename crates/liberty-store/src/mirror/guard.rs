//! Atomic in-transaction read-only mirror guards for bulk imports (`seed`) and
//! collaboration stores (`collaboration`).
//! Human review: locking order (`Tier 0 live_datasets FOR SHARE` -> `Tier 1 Dataset Shared`)
//! and TOCTOU-free replica enforcement.

use liberty_core::DatasetScope;
use sqlx::{PgConnection, Postgres, Transaction};

use super::MirrorStatus;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::locks::{self, LockClass, LockMode};
use crate::pool::TrackedPool;

pub(super) enum AllowedMirrorStates {
    Bootstrapping,
    Active,
    LiveOrPaused,
    Any,
}

impl AllowedMirrorStates {
    fn permits(self, state: &str) -> bool {
        match self {
            Self::Bootstrapping => state == MirrorStatus::Bootstrapping.as_str(),
            Self::Active => {
                state == MirrorStatus::Bootstrapping.as_str()
                    || state == MirrorStatus::Streaming.as_str()
            }
            Self::LiveOrPaused => {
                state == MirrorStatus::Streaming.as_str() || state == MirrorStatus::Paused.as_str()
            }
            Self::Any => true,
        }
    }
}

pub(super) struct LockedMirrorState {
    pub(super) last_event_id: Option<String>,
    pub(super) last_transaction_id: Option<String>,
}

/// Opens a mirror write transaction in the global lock order:
/// Tier 0 (`live_datasets FOR SHARE`) -> Tier 1 (`Dataset` exclusive) ->
/// optional Tier 2 (`Sequencer` exclusive) -> optional Tier 5 (`mirror_state FOR UPDATE`).
pub(super) async fn begin_mirror_tx(
    pool: &TrackedPool,
    ds: &DatasetHandle,
    with_sequencer: bool,
    allowed_state: Option<AllowedMirrorStates>,
) -> Result<(Transaction<'static, Postgres>, Option<LockedMirrorState>), StoreError> {
    let mut tx = pool.begin_owned().await?;
    locks::lock_live_dataset_row(&mut tx, ds).await?;
    locks::take(&mut tx, LockClass::Dataset, ds.id, LockMode::Exclusive).await?;
    if with_sequencer {
        locks::take(&mut tx, LockClass::Sequencer, ds.id, LockMode::Exclusive).await?;
    }
    let locked = match allowed_state {
        Some(allowed) => Some(lock_mirror_row(&mut tx, ds, allowed).await?),
        None => None,
    };
    Ok((tx, locked))
}

async fn lock_mirror_row(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
    allowed: AllowedMirrorStates,
) -> Result<LockedMirrorState, StoreError> {
    let row = sqlx::query!(
        "SELECT state, last_event_id, last_transaction_id FROM public.mirror_state
         WHERE dataset_id = $1 FOR UPDATE",
        ds.id,
    )
    .fetch_optional(tx)
    .await?
    .ok_or_else(|| StoreError::MirrorNotActive(ds.scope.clone()))?;
    if !allowed.permits(&row.state) {
        return Err(StoreError::MirrorNotActive(ds.scope.clone()));
    }
    Ok(LockedMirrorState {
        last_event_id: row.last_event_id,
        last_transaction_id: row.last_transaction_id,
    })
}

/// Result of checking a target dataset scope's mirror state inside an open
/// collaboration commit transaction.
pub(crate) enum ScopeMirrorGuard {
    /// Target dataset is absent or not mirrored; the collaboration write may proceed.
    Allowed,
    /// Target dataset is an active read-only mirror replica (`OL005` equivalent).
    Mirrored,
    /// Acquiring the Tier 0/1 lock on the target dataset failed (e.g. `lock_timeout`).
    LockFailed(sqlx::Error),
}

/// Rejects writes to `ds` inside a transaction that already holds Tier 1
/// (`LockClass::Dataset`, shared or exclusive), preventing `seed::import` and
/// `seed::job` from bypassing `OL005`.
pub(crate) async fn ensure_not_mirrored_dataset(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
) -> Result<(), StoreError> {
    let mirrored = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM public.mirror_state WHERE dataset_id = $1
           ) AS "mirrored!""#,
        ds.id,
    )
    .fetch_one(tx)
    .await?;
    if mirrored {
        return Err(StoreError::ReadOnlyMirrorReplica(ds.scope.clone()));
    }
    Ok(())
}

/// Atomically locks the target live dataset (`Tier 0 FOR SHARE` -> `Tier 1
/// Dataset Shared`) inside an open collaboration commit transaction and checks
/// `public.mirror_state`, eliminating the pre-transaction TOCTOU window.
pub(crate) async fn ensure_not_mirrored_scope_in_tx(
    tx: &mut PgConnection,
    scope: &DatasetScope,
) -> Result<ScopeMirrorGuard, StoreError> {
    let ds_id = match sqlx::query_scalar!(
        r#"SELECT d.dataset_id AS "dataset_id!"
         FROM public.live_datasets d
         WHERE d.project_id = $1 AND d.name = $2
         FOR SHARE"#,
        scope.project.as_str(),
        scope.dataset.as_str(),
    )
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(id) => id,
        Err(err) => return Ok(ScopeMirrorGuard::LockFailed(err)),
    };
    let Some(ds_id) = ds_id else {
        return Ok(ScopeMirrorGuard::Allowed);
    };
    if let Err(err) = locks::dataset_live_lock(&mut *tx, ds_id).await {
        return Ok(ScopeMirrorGuard::LockFailed(err));
    }
    let mirrored = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM public.mirror_state WHERE dataset_id = $1
           ) AS "mirrored!""#,
        ds_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if mirrored {
        return Ok(ScopeMirrorGuard::Mirrored);
    }
    Ok(ScopeMirrorGuard::Allowed)
}
