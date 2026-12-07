//! Garbage-collection scans: the claims a sweep may release
//! ([`AssetBlobs::gc_candidates`], resumable by a keyset cursor) and the
//! deletions a crashed or failed sweep left behind
//! ([`AssetBlobs::gc_abandoned`]). Releasing and deleting: `gc_release.rs`.
//!
//! # Why the candidate scan may renew claims (human review)
//!
//! [`AssetBlobs::gc_candidates`] renews `last_claimed` of the claims it
//! finds referenced, without the advisory lock, so later scans read past
//! them (otherwise every sweep would re-read every old live claim, and its
//! cost would grow with the catalog instead of its limit). This is safe and
//! cannot hide a blob:
//!
//! - **Safety.** Renewing only moves `last_claimed` forward, which can only
//!   turn a release into `RecentlyClaimed`, never allow one; the release
//!   re-checks age and references under the lock anyway. A renewal racing
//!   the release of the same claim finds no row and does nothing.
//! - **Liveness.** A claim is renewed only when the scan's snapshot saw an
//!   asset document of its project naming the blob. If that document is
//!   deleted during or just after the scan, the release is delayed by at
//!   most one grace period: the first scan after it sees no document,
//!   never renews, and returns the claim.
//!
//! # Why a cursor
//!
//! Unreferenced claims are not renewed, so a sweep that cannot release some
//! of them (their object deletes keep failing) would get the same ones from
//! every scan that starts at the oldest claim, and never reach the rest. A
//! sweep passes each scan's [`GcScan::next`] to the next scan instead, so
//! it reaches every old claim once (`tests/it/assets/gc.rs`
//! `the_scan_resumes_after_blobs_it_cannot_collect`).

use std::time::Duration;

use liberty_core::{GcGrace, ProjectId, Sha256Hex};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::blobs::{AssetBlobs, interval, lock_blob, sha256_column};
use super::gc_release::abandonment_age;
use crate::catalog::decode;
use crate::error::StoreError;

/// A project's claim of a blob, as a scan returns it
/// ([`AssetBlobs::gc_release`] takes it back).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GcClaim {
    /// The claiming project.
    pub project: ProjectId,
    /// The claimed blob.
    pub sha256: Sha256Hex,
}

/// Where the next [`AssetBlobs::gc_candidates`] scan starts: after the
/// last claim this one read, in `(last_claimed, project, sha256)` order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcCursor {
    last_claimed: OffsetDateTime,
    project: ProjectId,
    sha256: Sha256Hex,
}

/// One scan of [`AssetBlobs::gc_candidates`]. `Cursor` is the store's
/// [`GcCursor`]; an in-memory catalog (a test fake of the asset service's
/// port) brings its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcScan<Cursor = GcCursor> {
    /// Claims older than the grace period whose project has no asset
    /// document naming the blob: release each with
    /// [`AssetBlobs::gc_release`].
    pub unreferenced: Vec<GcClaim>,
    /// How many claims the scan read (referenced ones included).
    pub scanned: u32,
    /// Where the next scan of this sweep starts; `None` when this scan
    /// reached the end (fewer claims than its limit).
    pub next: Option<Cursor>,
}

impl AssetBlobs<'_> {
    /// Scans up to `limit` claims older than `grace`, after `after` (from
    /// the oldest when `None`), and returns the unreferenced ones.
    /// Referenced ones are renewed, so a live claim is re-read once per
    /// grace period, not by every sweep. One statement: a range scan of
    /// `asset_claims_gc` and one probe of `documents_asset_sha1` per claim,
    /// `O(limit · log n)`.
    pub async fn gc_candidates(
        &self,
        grace: GcGrace,
        after: Option<&GcCursor>,
        limit: u32,
    ) -> Result<GcScan, StoreError> {
        let rows = sqlx::query_file!(
            "src/assets/gc_candidates.sql",
            interval(grace.get())?,
            after.map(|cursor| cursor.last_claimed),
            after.map(|cursor| cursor.project.as_str()),
            after.map(|cursor| cursor.sha256.as_bytes().as_slice()),
            i64::from(limit),
        )
        .fetch_all(&self.catalog.pool)
        .await?;
        let scanned =
            u32::try_from(rows.len()).map_err(|error| StoreError::InvalidStoredValue {
                column: "asset_claims",
                value: rows.len().to_string(),
                reason: error.to_string(),
            })?;
        let mut unreferenced = Vec::new();
        let mut next = None;
        for row in rows {
            let claim = GcClaim {
                project: decode("asset_claims.project_id", row.project_id)?,
                sha256: sha256_column(row.sha256)?,
            };
            if !row.referenced {
                unreferenced.push(claim.clone());
            }
            next = Some(GcCursor {
                last_claimed: row.last_claimed,
                project: claim.project,
                sha256: claim.sha256,
            });
        }
        Ok(GcScan {
            unreferenced,
            scanned,
            next: next.filter(|_| scanned >= limit),
        })
    }

    /// Up to `limit` blobs whose deletion mark is abandoned (older than
    /// twice `deadline`, see `gc_release.rs`): their sweeper crashed, or
    /// gave up when the object delete failed or timed out. Finish each with [`AssetBlobs::gc_resume`]. One range
    /// scan of the partial index `asset_blobs_deleting`.
    pub async fn gc_abandoned(
        &self,
        deadline: Duration,
        limit: u32,
    ) -> Result<Vec<Sha256Hex>, StoreError> {
        sqlx::query_scalar!(
            "SELECT sha256 FROM asset_blobs
             WHERE deleting_since < statement_timestamp() - $1::interval
             ORDER BY deleting_since
             LIMIT $2",
            abandonment_age(deadline)?,
            i64::from(limit),
        )
        .fetch_all(&self.catalog.pool)
        .await?
        .into_iter()
        .map(sha256_column)
        .collect()
    }
}

/// Releases `project_id`'s claim of `sha256` during tombstoned-dataset purge
/// under `sha256`'s advisory lock ([`lock_blob`]). Re-verifies under the lock
/// that no live dataset of `project_id` references the blob and that either
/// the claim is older than `grace` or `project_id` has no remaining live
/// datasets.
///
/// When this deletes the last claim of `sha256`, marks the blob abandoned
/// (`stored_at = NULL, deleting_since = to_timestamp(0)`) because no object
/// delete is currently in flight: `gc_abandoned` reclaims the bytes on the
/// very next sweep, while an immediate re-upload takes the row over as
/// [`BlobClaim::New`](super::BlobClaim::New) without stalling behind
/// `BlobClaim::Deleting`.
pub(crate) async fn release_claim_for_purge(
    tx: &mut PgConnection,
    project_id: &str,
    sha256: &Sha256Hex,
    grace: GcGrace,
) -> Result<bool, StoreError> {
    let sha = sha256.as_bytes().as_slice();
    lock_blob(tx, sha256).await?;
    sqlx::query!(
        "SELECT 1 AS \"one!\" FROM public.asset_blobs WHERE sha256 = $1 FOR NO KEY UPDATE",
        sha,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let removed = sqlx::query_file!(
        "src/manage/purge/release_claim.sql",
        sha,
        project_id,
        interval(grace.get())?,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Ok(false);
    }
    sqlx::query!(
        r#"UPDATE public.asset_blobs
           SET stored_at = NULL, deleting_since = to_timestamp(0)
           WHERE sha256 = $1
             AND deleting_since IS NULL
             AND NOT EXISTS (SELECT 1 FROM public.asset_claims WHERE sha256 = $1)"#,
        sha,
    )
    .execute(&mut *tx)
    .await?;
    Ok(true)
}
