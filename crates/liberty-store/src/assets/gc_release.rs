//! Releasing a claim and deleting a blob no project claims, in three
//! steps (human review):
//!
//! 1. **Release** (transaction, under the blob's lock): re-check that the
//!    claim is older than the grace period and that no asset document of
//!    its project names the blob; delete the claim. If another project
//!    still claims the blob, stop ([`BlobGcVerdict::Released`]). Otherwise
//!    mark the blob deleting (`stored_at` cleared, `deleting_since` set)
//!    and commit, releasing the lock.
//! 2. **Delete the objects**, outside any transaction, within a deadline
//!    that counts from just before the marking statement: a slow commit or
//!    a stalled process eats into it, so no sweep deletes more than one
//!    deadline after its mark.
//!    Claims meanwhile answer `Deleting` and lookups `NoBlob`, so no upload
//!    stores bytes this delete could remove, and nothing serves bytes it
//!    may already have removed.
//! 3. **Delete the row** (transaction, under the lock) only if it still
//!    carries this sweep's mark.
//!
//! If step 2 fails or times out, or the sweeper dies between the steps,
//! the blob stays marked until the mark is abandoned ([`abandonment_age`]).
//! Then either [`AssetBlobs::gc_abandoned`] lists it and
//! [`AssetBlobs::gc_resume`] re-marks it and runs steps 2 and 3 again
//! (object deletes are idempotent), or an upload's claim takes the row over
//! (clears the mark, answers `New`). Either way the old sweep's step 3
//! matches no mark and deletes nothing.

use std::future::Future;
use std::time::Duration;

use liberty_core::{GcGrace, Sha256Hex};
use time::OffsetDateTime;
use tokio::time::Instant;

use sqlx::postgres::types::PgInterval;
use sqlx::{Acquire as _, PgConnection};

use super::blobs::{AssetBlobs, interval, lock_blob};
use super::gc::GcClaim;
use crate::error::StoreError;

/// How old a deletion mark must be to count as abandoned: twice the
/// object-delete `deadline`. The one home of this rule; `gc_abandoned`,
/// `gc_resume` and a claim's takeover (`claim.rs`) all use it.
///
/// The assumption it rests on: a live sweeper gives step 2 up one
/// `deadline` after its mark (counted from before the marking statement,
/// see `delete_marked`), and its deleter's client times out at the same deadline
/// (`BlobDeleter`), so after twice the deadline no sweep still deletes this
/// blob's objects, except a delete request the object store received in
/// time but applies more than one deadline late. Such a request would
/// remove bytes uploaded after the takeover.
pub(super) fn abandonment_age(deadline: Duration) -> Result<PgInterval, StoreError> {
    interval(deadline.saturating_mul(2))
}

/// What [`AssetBlobs::gc_release`] or [`AssetBlobs::gc_resume`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobGcVerdict {
    /// The claim was released and, as no project claimed the blob any
    /// more, its objects and then its row were deleted.
    Deleted,
    /// The claim was released; another project still claims the blob, so
    /// its bytes stay.
    Released,
    /// An asset document of the claiming project names the blob: kept.
    Referenced,
    /// The claim was renewed within the grace period: kept.
    RecentlyClaimed,
    /// Nothing to do: the claim (or the marked row) is gone, or was
    /// re-marked by another sweeper first.
    Missing,
}

/// Why the objects of a blob marked for deletion were not deleted; the
/// blob stays marked until [`AssetBlobs::gc_resume`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GcObjectsError<E> {
    /// The caller's delete failed.
    #[error("deleting the blob's objects failed: {0}")]
    Failed(E),
    /// The caller's delete did not finish within the deadline.
    #[error("deleting the blob's objects did not finish within the deadline")]
    TimedOut,
}

/// The outcome of a release or resume: a store failure (outer), or what
/// happened to the blob (inner, `Err` when its objects were not deleted).
pub type GcOutcome<E> = Result<Result<BlobGcVerdict, GcObjectsError<E>>, StoreError>;

impl AssetBlobs<'_> {
    /// Releases `claim` if, under the blob's lock, it is still older than
    /// `grace` and unreferenced in its project; deletes the blob when no
    /// other project claims it, with `delete_objects` (run once, outside
    /// any transaction, cancelled `deadline` after the mark). See the module docs
    /// for the steps. Each locked step is a few `O(log n)` statements.
    pub async fn gc_release<F, Fut, E>(
        &self,
        claim: &GcClaim,
        grace: GcGrace,
        deadline: Duration,
        delete_objects: F,
    ) -> GcOutcome<E>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<(), E>> + Send,
    {
        let grace_interval = interval(grace.get())?;
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let step = release_step_one(&mut tx, claim, &grace_interval).await?;
        tx.commit().await?;
        drop(conn);
        match step {
            StepOne::Done(verdict) => Ok(Ok(verdict)),
            StepOne::Marked(mark, started) => {
                self.delete_marked(&claim.sha256, mark, started + deadline, delete_objects)
                    .await
            }
        }
    }

    /// Finishes the deletion of a blob [`AssetBlobs::gc_abandoned`]
    /// listed: re-marks it under its lock if it is still abandoned, then
    /// deletes its objects and row as [`AssetBlobs::gc_release`] does.
    pub async fn gc_resume<F, Fut, E>(
        &self,
        sha256: &Sha256Hex,
        deadline: Duration,
        delete_objects: F,
    ) -> GcOutcome<E>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<(), E>> + Send,
    {
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        lock_blob(&mut tx, sha256).await?;
        let started = Instant::now();
        let mark = sqlx::query_scalar!(
            r#"UPDATE asset_blobs SET deleting_since = statement_timestamp()
               WHERE sha256 = $1 AND deleting_since < statement_timestamp() - $2::interval
               RETURNING deleting_since AS "deleting_since!""#,
            sha256.as_bytes().as_slice(),
            abandonment_age(deadline)?,
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        drop(conn);
        match mark {
            None => Ok(Ok(BlobGcVerdict::Missing)),
            Some(mark) => {
                self.delete_marked(sha256, mark, started + deadline, delete_objects)
                    .await
            }
        }
    }

    /// Steps 2 and 3: the objects (no transaction open), then the row if
    /// it still carries `mark`. `give_up_at` is one deadline after the
    /// clock was read just before `mark` was written, so a stall between
    /// the mark and this call (a slow commit, a paused process) shortens
    /// the delete instead of pushing it towards the point where a claim
    /// may take the mark over (`abandonment_age`). Past `give_up_at` the
    /// deleter is not called at all: `timeout_at` alone would still poll
    /// it once.
    async fn delete_marked<F, Fut, E>(
        &self,
        sha256: &Sha256Hex,
        mark: OffsetDateTime,
        give_up_at: Instant,
        delete_objects: F,
    ) -> GcOutcome<E>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<(), E>> + Send,
    {
        if Instant::now() >= give_up_at {
            return Ok(Err(GcObjectsError::TimedOut));
        }
        match tokio::time::timeout_at(give_up_at, delete_objects()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Ok(Err(GcObjectsError::Failed(error))),
            Err(_elapsed) => return Ok(Err(GcObjectsError::TimedOut)),
        }
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        lock_blob(&mut tx, sha256).await?;
        let deleted = sqlx::query!(
            "DELETE FROM asset_blobs WHERE sha256 = $1 AND deleting_since = $2",
            sha256.as_bytes().as_slice(),
            mark,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(Ok(if deleted == 1 {
            BlobGcVerdict::Deleted
        } else {
            BlobGcVerdict::Missing
        }))
    }
}

enum StepOne {
    Done(BlobGcVerdict),
    Marked(OffsetDateTime, Instant),
}

async fn release_step_one(
    tx: &mut PgConnection,
    claim: &GcClaim,
    grace: &PgInterval,
) -> Result<StepOne, StoreError> {
    let sha256 = claim.sha256.as_bytes().as_slice();
    lock_blob(tx, &claim.sha256).await?;
    // Lock `asset_blobs` before `asset_claims` (matching `claim_in` and
    // `fork::renew_asset_claims`) so any concurrent fork holding `FOR SHARE`
    // commits its claims first and no lock-order inversion can occur.
    sqlx::query!(
        "SELECT 1 AS \"one!\" FROM public.asset_blobs WHERE sha256 = $1 FOR NO KEY UPDATE",
        sha256,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(kept) = recheck_verdict(tx, claim, grace).await? {
        return Ok(StepOne::Done(kept));
    }
    let deleted = sqlx::query_file!(
        "src/assets/gc_delete_claim.sql",
        claim.project.as_str(),
        sha256,
        grace,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if deleted == 0 {
        let verdict = recheck_verdict(tx, claim, grace)
            .await?
            .unwrap_or(BlobGcVerdict::RecentlyClaimed);
        return Ok(StepOne::Done(verdict));
    }
    let started = Instant::now();
    let mark = sqlx::query_scalar!(
        r#"UPDATE asset_blobs SET stored_at = NULL, deleting_since = statement_timestamp()
           WHERE sha256 = $1 AND NOT EXISTS (SELECT 1 FROM asset_claims WHERE sha256 = $1)
           RETURNING deleting_since AS "deleting_since!""#,
        sha256,
    )
    .fetch_optional(&mut *tx)
    .await?;
    Ok(match mark {
        None => StepOne::Done(BlobGcVerdict::Released),
        Some(mark) => StepOne::Marked(mark, started),
    })
}

/// Rechecks `claim`'s GC liveness under its blob advisory lock. Returns
/// `Some(verdict)` when the claim must be kept or is already gone.
async fn recheck_verdict(
    tx: &mut PgConnection,
    claim: &GcClaim,
    grace: &PgInterval,
) -> Result<Option<BlobGcVerdict>, StoreError> {
    let state = sqlx::query_file!(
        "src/assets/gc_recheck.sql",
        claim.project.as_str(),
        claim.sha256.as_bytes().as_slice(),
        grace,
    )
    .fetch_optional(tx)
    .await?;
    Ok(match state {
        None => Some(BlobGcVerdict::Missing),
        Some(state) if state.recent => Some(BlobGcVerdict::RecentlyClaimed),
        Some(state) if state.referenced => Some(BlobGcVerdict::Referenced),
        Some(_) => None,
    })
}
