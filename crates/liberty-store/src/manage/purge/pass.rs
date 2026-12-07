//! Tombstoned dataset purge entry point, options, report and tombstone
//! claiming (task MD4, human review: data deletion).

use std::num::NonZeroU32;

use liberty_core::GcGrace;
use sqlx::{Acquire as _, PgConnection};

use super::claims::{find_releasable_claims, release_claims_batch};
use super::rows::purge_rows_or_finalize;
use crate::error::StoreError;
use crate::store::Store;

/// Default per-table row limit for one bounded dataset-purge batch.
pub const DEFAULT_DATASET_PURGE_BATCH: NonZeroU32 = NonZeroU32::MIN.saturating_add(499);

/// Options for one bounded tombstoned-dataset purge pass
/// ([`Store::purge_deleted_datasets_once`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatasetPurgeOptions {
    /// Maximum asset claims released or rows deleted per table in one pass.
    pub batch_limit: NonZeroU32,
    /// Grace period protecting in-flight uploads on sibling live datasets of
    /// the same project (`Limits::DEFAULT.assets.gc_grace`).
    pub gc_grace: GcGrace,
}

impl Default for DatasetPurgeOptions {
    fn default() -> Self {
        Self {
            batch_limit: DEFAULT_DATASET_PURGE_BATCH,
            gc_grace: GcGrace::DEFAULT,
        }
    }
}

/// Summary of one bounded tombstoned-dataset purge pass
/// ([`Store::purge_deleted_datasets_once`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PurgeReport {
    /// Tombstoned `public.datasets` rows removed after draining all rows and claims.
    pub datasets_removed: u64,
    /// Write-path and history rows deleted in this pass.
    pub rows_deleted: u64,
    /// Project `asset_claims` rows released in this pass.
    pub claims_deleted: u64,
    /// Whether another bounded pass has immediate work remaining.
    pub more_work: bool,
}

pub(super) struct TombstonedDataset {
    pub(super) dataset_id: i32,
    pub(super) project_id: String,
    pub(super) name: String,
}

impl Store {
    /// Runs one bounded purge pass over tombstoned datasets (`deleted_at IS
    /// NOT NULL`). Concurrent workers skip claimed rows. Safe to resume
    /// after a crash. Human review: data deletion.
    pub async fn purge_deleted_datasets_once(
        &self,
        options: DatasetPurgeOptions,
    ) -> Result<PurgeReport, StoreError> {
        let limit = pg_batch_limit(options.batch_limit)?;
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let Some(target) = claim_tombstoned_dataset(&mut tx).await? else {
            tx.commit().await?;
            return Ok(PurgeReport::default());
        };
        let candidates = find_releasable_claims(&mut tx, &target, limit, options.gc_grace).await?;
        if !candidates.is_empty() {
            let claims_deleted =
                release_claims_batch(&mut tx, &target, candidates, options.gc_grace).await?;
            tx.commit().await?;
            // Never bypass Phase 1 into Phase 2 even when `claims_deleted == 0`
            // (all candidates raced with another release or live upload): let
            // the next pass re-scan `find_releasable_claims` so remaining asset
            // documents are never deleted before their claims are released.
            return Ok(PurgeReport {
                claims_deleted,
                more_work: true,
                ..PurgeReport::default()
            });
        }
        purge_rows_or_finalize(tx, &target, limit).await
    }
}

fn pg_batch_limit(batch_limit: NonZeroU32) -> Result<i32, StoreError> {
    let clamped = batch_limit.get().min(i32::MAX.cast_unsigned());
    i32::try_from(clamped).map_err(|error| StoreError::InvalidStoredValue {
        column: "purge_batch_limit",
        value: clamped.to_string(),
        reason: error.to_string(),
    })
}

/// Keep foreign key checks compatible with the claim until the purge
/// acquires the exclusive dataset lock (see [`crate::locks`]).
async fn claim_tombstoned_dataset(
    tx: &mut PgConnection,
) -> Result<Option<TombstonedDataset>, StoreError> {
    let row = sqlx::query!(
        r#"SELECT dataset_id, project_id, name
           FROM public.datasets WHERE deleted_at IS NOT NULL
           ORDER BY deleted_at, dataset_id
           LIMIT 1
           FOR NO KEY UPDATE SKIP LOCKED"#,
    )
    .fetch_optional(tx)
    .await?;
    Ok(row.map(|r| TombstonedDataset {
        dataset_id: r.dataset_id,
        project_id: r.project_id,
        name: r.name,
    }))
}
