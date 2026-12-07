//! A project claiming a blob, and an upload marking its bytes stored, each
//! under the blob's advisory lock (the protocol: `blobs.rs`).
//!
//! An upload runs [`AssetBlobs::claim`] → put the bytes (on
//! [`BlobClaim::New`]) → [`AssetBlobs::mark_stored`] → commit its asset
//! document. Claiming first means a concurrent collection sees a fresh
//! claim and keeps the blob until the document exists (`gc.rs`); marking
//! after the put means no lookup or later claim trusts bytes that a crashed
//! put never wrote.

use std::time::Duration;

use liberty_core::{ProjectId, Sha256Hex};
use serde_json::value::RawValue;
use sqlx::postgres::types::PgInterval;
use sqlx::{Acquire as _, PgConnection};

use super::blobs::{AssetBlobs, NewBlob, lock_blob, sha256_column, size_column};
use super::gc_release::abandonment_age;
use crate::error::StoreError;
use crate::sqlstate::constraint_name;

/// The result of [`AssetBlobs::claim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobClaim {
    /// The project now claims the blob, but no upload has marked its bytes
    /// stored (the row is new, or an earlier put did not finish): the
    /// caller stores the bytes, then calls [`AssetBlobs::mark_stored`].
    New,
    /// The project now claims the blob and its bytes are stored: nothing
    /// to put (the probe of the first claim is kept).
    Existing,
    /// A stored blob has the same SHA-1 and a different SHA-256: nothing
    /// was written, and the upload must not resolve to it.
    Collision {
        /// The stored blob's SHA-256.
        existing_sha256: Sha256Hex,
    },
    /// Garbage collection is deleting the blob's objects: nothing was
    /// written. Storing the bytes now could lose them to that delete, so
    /// the caller retries the claim. The wait is bounded by twice
    /// [`AssetLimits::gc_delete_deadline`](liberty_core::AssetLimits) from
    /// the start of the deletion: after that a claim takes the abandoned
    /// mark over and answers `New`.
    Deleting,
}

/// How often one claim re-reads after its insert met a row with its SHA-1
/// that it then could not find. Each retry needs a concurrent colliding
/// insert that is deleted again before the next read, so a second attempt
/// settles every real case; the bound turns a livelock into an error.
const CLAIM_ATTEMPTS: usize = 3;

impl AssetBlobs<'_> {
    /// `project` claims `blob`, in one transaction under the blob's lock
    /// (see [`BlobClaim`] for the outcomes). A deletion mark older than
    /// twice `gc_delete_deadline` is abandoned (`gc_release.rs`): the claim
    /// clears it and answers `New`. A stored row with this
    /// SHA-256 and another SHA-1 is [`StoreError::BlobDigestMismatch`];
    /// an unknown project is [`StoreError::ProjectNotFound`]. Up to four
    /// statements after the lock, each `O(log n)` (unique-index probes).
    pub async fn claim(
        &self,
        project: &ProjectId,
        blob: &NewBlob<'_>,
        gc_delete_deadline: Duration,
    ) -> Result<BlobClaim, StoreError> {
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let claim = claim_in(&mut tx, project, blob, gc_delete_deadline).await?;
        tx.commit().await?;
        Ok(claim)
    }

    /// Records that the bytes of blob `sha256` are in the object store,
    /// after `project`'s put that followed [`BlobClaim::New`]; the first
    /// mark is kept. [`StoreError::BlobNotClaimed`] when no row awaits them
    /// or `project` no longer claims it (collected since: a stalled upload
    /// must not mark a row another upload re-created and is still putting).
    /// Two statements, `O(log n)`.
    pub async fn mark_stored(
        &self,
        project: &ProjectId,
        sha256: &Sha256Hex,
    ) -> Result<(), StoreError> {
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        lock_blob(&mut tx, sha256).await?;
        let marked = sqlx::query!(
            "UPDATE asset_blobs SET stored_at = coalesce(stored_at, statement_timestamp())
             WHERE sha256 = $1 AND deleting_since IS NULL
               AND EXISTS (SELECT 1 FROM asset_claims WHERE sha256 = $1 AND project_id = $2)",
            sha256.as_bytes().as_slice(),
            project.as_str(),
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if marked == 0 {
            return Err(StoreError::BlobNotClaimed { sha256: *sha256 });
        }
        tx.commit().await?;
        Ok(())
    }
}

/// [`AssetBlobs::claim`] inside `tx`, which keeps the blob's lock until it
/// ends: the one claim path, for a transaction that also commits the asset
/// document naming the blob.
pub(crate) async fn claim_in(
    tx: &mut PgConnection,
    project: &ProjectId,
    blob: &NewBlob<'_>,
    gc_delete_deadline: Duration,
) -> Result<BlobClaim, StoreError> {
    let size = size_column(blob.size)?;
    let abandoned = abandonment_age(gc_delete_deadline)?;
    lock_blob(tx, &blob.sha256).await?;
    for _ in 0..CLAIM_ATTEMPTS {
        let stored = match settle_blob(tx, blob, size, &abandoned).await? {
            Settled::Claimable { stored } => stored,
            Settled::Answered(claim) => return Ok(claim),
            Settled::Retry => continue,
        };
        record_claim(tx, project, &blob.sha256).await?;
        return Ok(if stored {
            BlobClaim::Existing
        } else {
            BlobClaim::New
        });
    }
    Err(StoreError::ClaimContention { sha1: blob.sha1 })
}

/// What one read of the blob's row, under its lock, settled.
enum Settled {
    /// The project may claim the row; `stored` when its bytes are stored.
    Claimable { stored: bool },
    /// The claim is answered without claiming the row.
    Answered(BlobClaim),
    /// The insert met a colliding row that is gone again: read again.
    Retry,
}

/// Reads the blob's row and settles it: takes an abandoned deletion mark
/// over, or inserts the row when there is none. A row with this SHA-256
/// and another SHA-1 is [`StoreError::BlobDigestMismatch`].
async fn settle_blob(
    tx: &mut PgConnection,
    blob: &NewBlob<'_>,
    size: i64,
    abandoned: &PgInterval,
) -> Result<Settled, StoreError> {
    let (sha256, sha1) = (blob.sha256.as_bytes(), blob.sha1.as_bytes());
    // Under the lock, this SHA-256's row cannot change until commit.
    let row = sqlx::query!(
        r#"SELECT sha1, stored_at IS NOT NULL AS "stored!",
                      deleting_since IS NOT NULL AS "deleting!",
                      coalesce(deleting_since < statement_timestamp() - $2::interval, false)
                        AS "abandoned!"
               FROM asset_blobs WHERE sha256 = $1"#,
        sha256.as_slice(),
        abandoned,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return insert_blob(tx, blob, size).await;
    };
    if row.sha1 != sha1.as_slice() {
        return Err(StoreError::BlobDigestMismatch {
            sha256: blob.sha256,
        });
    }
    if row.deleting && !row.abandoned {
        return Ok(Settled::Answered(BlobClaim::Deleting));
    }
    if row.deleting {
        // Abandoned: take the row over. Its old sweep's step 3 now
        // matches no mark; `stored_at` is already NULL.
        sqlx::query!(
            "UPDATE asset_blobs SET deleting_since = NULL WHERE sha256 = $1",
            sha256.as_slice(),
        )
        .execute(&mut *tx)
        .await?;
        return Ok(Settled::Claimable { stored: false });
    }
    Ok(Settled::Claimable { stored: row.stored })
}

/// Inserts the blob's row, which does not exist. The SHA-1 constraint is
/// the only one that can conflict (another blob, under another lock). The
/// insert waits for an uncommitted colliding row; its statement then sees
/// it.
async fn insert_blob(
    tx: &mut PgConnection,
    blob: &NewBlob<'_>,
    size: i64,
) -> Result<Settled, StoreError> {
    let (sha256, sha1) = (blob.sha256.as_bytes(), blob.sha1.as_bytes());
    let inserted = sqlx::query!(
        "INSERT INTO asset_blobs (sha256, sha1, size, probe)
                     VALUES ($1, $2, $3, $4::text::json)
                     ON CONFLICT DO NOTHING",
        sha256.as_slice(),
        sha1.as_slice(),
        size,
        // As text: a `Json` bind is `jsonb`, which would
        // reorder the probe's keys before the `json` column
        // stores it.
        blob.probe.map(RawValue::get),
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted != 0 {
        return Ok(Settled::Claimable { stored: false });
    }
    let colliding = sqlx::query_scalar!(
        "SELECT sha256 FROM asset_blobs WHERE sha1 = $1 AND sha256 <> $2",
        sha1.as_slice(),
        sha256.as_slice(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    match colliding {
        Some(existing) => Ok(Settled::Answered(BlobClaim::Collision {
            existing_sha256: sha256_column(existing)?,
        })),
        // Deleted again since the insert met it: retry.
        None => Ok(Settled::Retry),
    }
}

/// Records `project`'s claim on blob `sha256`, now.
async fn record_claim(
    tx: &mut PgConnection,
    project: &ProjectId,
    sha256: &Sha256Hex,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO asset_claims (project_id, sha256, last_claimed)
             VALUES ($1, $2, statement_timestamp())
             ON CONFLICT (project_id, sha256) DO UPDATE SET last_claimed = excluded.last_claimed",
        project.as_str(),
        sha256.as_bytes().as_slice(),
    )
    .execute(&mut *tx)
    .await
    .map_err(unknown_project)?;
    Ok(())
}

/// A claim's foreign-key violation on `project_id` as
/// [`StoreError::ProjectNotFound`]; every other error classified as usual.
fn unknown_project(error: sqlx::Error) -> StoreError {
    if constraint_name(&error) == Some("asset_claims_project_id_fkey") {
        return StoreError::ProjectNotFound;
    }
    StoreError::from(error)
}
