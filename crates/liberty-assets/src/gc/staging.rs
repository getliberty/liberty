//! Deletes staging uploads older than `staging_max_age`: uploads whose
//! process died between staging and promotion (`blob/staging.rs`).
//!
//! # Why no lock is needed (human review)
//!
//! No catalog row names a staging key, so only its own upload ever reads
//! one. That upload stages its body while it arrives, then claims the blob
//! (a claim may answer `Deleting` until an abandoned mark expires, twice
//! `gc_delete_deadline`) and promotes it. So the invariant is
//! `staging_max_age > longest upload + 2 × gc_delete_deadline + clock skew`
//! (the age compares the store's `LastModified` with our clock).
//! [`liberty_core::Limits::check_staging_age`] enforces it, and
//! [`super::GcPolicy::from_limits`] takes only limits that passed it
//! ([`liberty_core::Limits::check`]).
//!
//! # Starvation
//!
//! A listing returns staging objects in key order, so keys whose delete
//! keeps failing would fill every batch and hide the rest. A sweep skips
//! the keys that failed in the sweep before (listing that many more), and
//! retries them in the sweep after.

use std::collections::HashSet;

use super::report::{GcReport, GcStopped, StagingFailure};
use super::sweeper::{GcPolicy, StoreHealth};
use crate::blob::{BlobError, BlobKey, BlobStore, StaleStaging};

/// Up to `policy.batch` staging objects older than the staging age,
/// leaving out `skip`. One listing of the staging prefix: O(staging
/// objects).
pub(super) async fn stale<B: BlobStore>(
    blobs: &B,
    policy: GcPolicy,
    skip: &HashSet<BlobKey>,
) -> Result<Vec<StaleStaging>, GcStopped> {
    let listed = blobs
        .staging_older_than(
            policy.staging_max_age.get(),
            policy.batch_len().saturating_add(skip.len()),
        )
        .await
        .map_err(GcStopped::StagingList)?;
    Ok(listed
        .into_iter()
        .filter(|object| !skip.contains(&object.key))
        .take(policy.batch_len())
        .collect())
}

/// Deletes the stale staging objects, one request each. A failed delete is
/// recorded (and its key added to `failed`, which the next sweep skips)
/// and the rest still run, unless the store counts as down.
pub(super) async fn delete<B: BlobStore>(
    blobs: &B,
    stale: Vec<StaleStaging>,
    report: &mut GcReport,
    health: &mut StoreHealth,
    failed: &mut HashSet<BlobKey>,
) -> Result<(), GcStopped> {
    for object in stale {
        let outcome = blobs.delete(&object.key).await;
        let down = health.request(outcome.as_ref().err());
        record(report, failed, object.key, outcome);
        if let Some(consecutive) = down {
            return Err(GcStopped::BlobStoreUnavailable { consecutive });
        }
    }
    Ok(())
}

fn record(
    report: &mut GcReport,
    failed: &mut HashSet<BlobKey>,
    key: BlobKey,
    outcome: Result<(), BlobError>,
) {
    match outcome {
        Ok(()) => report.staging_deleted += 1,
        Err(cause) => {
            failed.insert(key.clone());
            report.staging_failures.push(StagingFailure { key, cause });
        }
    }
}
