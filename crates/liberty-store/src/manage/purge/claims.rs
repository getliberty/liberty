//! Phase 1 of tombstoned-dataset purge: bounded `asset_claims` discovery and
//! locked release honoring `gc_grace` (human review: asset GC protocol).

use liberty_core::{GcGrace, Sha256Hex};
use sqlx::PgConnection;

use super::pass::TombstonedDataset;
use crate::assets::{blob_lock_key, interval, release_claim_for_purge, sha256_column};
use crate::error::StoreError;

/// Finds up to `limit` project asset claims referenced by `target`'s asset
/// documents that are unreferenced by any live dataset of `target.project_id`
/// and either older than `gc_grace` or in a project with no remaining live
/// datasets.
///
/// Streams in `documents_type_id` order (`ORDER BY d.type, d.id LIMIT $4`) so
/// each batch stays bounded without sorting all asset documents on every pass.
pub(super) async fn find_releasable_claims(
    tx: &mut PgConnection,
    target: &TombstonedDataset,
    limit: i32,
    gc_grace: GcGrace,
) -> Result<Vec<Sha256Hex>, StoreError> {
    let rows = sqlx::query_file_scalar!(
        "src/manage/purge/claim_candidates.sql",
        target.dataset_id,
        target.project_id.as_str(),
        interval(gc_grace.get())?,
        i64::from(limit),
    )
    .fetch_all(tx)
    .await?;
    rows.into_iter().map(sha256_column).collect()
}

/// Releases each candidate claim under its per-blob advisory lock in strict
/// global [`blob_lock_key`] order (deduplicating repeated digests from multiple
/// asset documents in the same batch).
pub(super) async fn release_claims_batch(
    tx: &mut PgConnection,
    target: &TombstonedDataset,
    mut candidates: Vec<Sha256Hex>,
    gc_grace: GcGrace,
) -> Result<u64, StoreError> {
    candidates.sort_by_key(|sha| (blob_lock_key(sha).key, *sha.as_bytes()));
    candidates.dedup();
    let mut deleted = 0_u64;
    for sha256 in candidates {
        if release_claim_for_purge(tx, &target.project_id, &sha256, gc_grace).await? {
            deleted = deleted.saturating_add(1);
        }
    }
    Ok(deleted)
}
