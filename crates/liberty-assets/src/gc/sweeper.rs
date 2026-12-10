//! [`GcSweeper`]: deletes blobs and derivatives no asset document names
//! once their last claim is older than `gc_grace`, finishes deletions an
//! earlier sweep abandoned, deletes stale staging uploads, and deletes the
//! derivatives whose source is gone (`orphans.rs`).
//!
//! # Protocol (human review)
//!
//! The sweeper decides nothing about safety itself: the scan only
//! proposes claims, and [`AssetCatalog::gc_release`] re-checks age and
//! references under the blob's lock before anything is deleted (the
//! protocol: `liberty-store/src/assets/gc_release.rs`). So a claim
//! renewed or a document committed between the scan and the release keeps
//! the blob, and two sweepers on two nodes that pick the same claim delete
//! it once (the second answers [`BlobGcVerdict::Missing`](crate::BlobGcVerdict)).
//!
//! # Cost
//!
//! One sweep is bounded by its [`GcBatch`](liberty_core::GcBatch),
//! whatever the catalog's size: up to `batch` abandoned deletions, one
//! candidate scan of `batch` claims (`O(batch · log n)` in the store) and
//! their releases, up to `batch` stale staging objects (one listing of
//! the staging prefix), and one listing of up to `batch` derived objects.
//! Scans resume where the previous sweep of this
//! sweeper stopped ([`AssetCatalog::Cursor`]) and wrap at the end, so every
//! old claim is reached and claims that keep failing never starve the
//! rest. A sweep stops early when deletes keep finding the store down
//! ([`GcStopped::BlobStoreUnavailable`]). Every node runs its own sweeper
//! every `gc_period`: the server's periodic worker calls
//! [`GcSweeper::sweep`] (backoff, shutdown and metrics are the runner's).

mod deadline;
mod policy;

use std::collections::HashSet;

use liberty_core::Sha256Hex;

pub use self::deadline::{deleter_store, gc_transport_limits};
pub use self::policy::GcPolicy;
pub(super) use self::policy::StoreHealth;
use super::report::{GcError, GcReport, GcStopped};
use super::{orphans, staging};
use crate::blob::{BlobError, BlobKey, BlobStore, DerivedCursor, StaleStaging};
use crate::catalog::{AssetCatalog, BlobGcVerdict, GcClaim, GcObjectsError};

/// What the next sweep would touch, found without deleting anything
/// (`liberty assets gc --dry-run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcDryRun {
    /// Abandoned deletions it would take up.
    pub abandoned: Vec<Sha256Hex>,
    /// Unreferenced old claims it would try to release (each re-checked
    /// under its lock at release time).
    pub unreferenced: Vec<GcClaim>,
    /// Stale staging objects it would delete.
    pub stale_staging: Vec<StaleStaging>,
    /// Derivative sources whose original is gone, among the next page.
    pub orphans: Vec<Sha256Hex>,
}

/// Collects unreferenced blobs, their derivatives and stale staging
/// uploads of one blob store, through one catalog.
pub struct GcSweeper<B, C: AssetCatalog> {
    blobs: B,
    catalog: C,
    policy: GcPolicy,
    /// Where this sweeper's next candidate scan starts.
    cursor: Option<C::Cursor>,
    /// Staging keys whose delete failed in the last sweep.
    staging_skip: HashSet<BlobKey>,
    /// Where this sweeper's next listing of derived objects starts.
    derived_cursor: Option<DerivedCursor>,
}

impl<B: BlobStore, C: AssetCatalog> GcSweeper<B, C> {
    /// A sweeper deleting from `blobs` (built by [`deleter_store`], so its
    /// client times out within the delete deadline).
    pub fn new(blobs: B, catalog: C, policy: GcPolicy) -> Self {
        Self {
            blobs,
            catalog,
            policy,
            cursor: None,
            staging_skip: HashSet::new(),
            derived_cursor: None,
        }
    }

    /// One sweep: abandoned deletions, then a candidate scan and its
    /// releases, then stale staging uploads, then orphaned derivatives.
    /// Failed object or staging
    /// deletes are recorded in the report and retried by a later sweep; a
    /// catalog or listing failure, or a store that keeps failing, stops the
    /// sweep ([`GcError`], with what it did before).
    pub async fn sweep(&mut self) -> Result<GcReport, GcError> {
        let mut report = GcReport::default();
        match self.sweep_into(&mut report).await {
            Ok(()) => Ok(report),
            Err(cause) => Err(GcError {
                partial: Box::new(report),
                cause,
            }),
        }
    }

    async fn sweep_into(&mut self, report: &mut GcReport) -> Result<(), GcStopped> {
        let policy = self.policy;
        let batch = policy.batch.get();
        let mut health = StoreHealth::new(policy);
        for sha256 in self
            .catalog
            .gc_abandoned(policy.delete_deadline, batch)
            .await?
        {
            let outcome = self
                .catalog
                .gc_resume(&sha256, policy.delete_deadline, &self.blobs)
                .await?;
            report.abandoned += 1;
            record(report, &mut health, &sha256, outcome)?;
        }
        let scan = self
            .catalog
            .gc_candidates(policy.grace, self.cursor.as_ref(), batch)
            .await?;
        report.scan_wrapped = scan.next.is_none();
        self.cursor = scan.next;
        for claim in &scan.unreferenced {
            let outcome = self
                .catalog
                .gc_release(claim, policy.grace, policy.delete_deadline, &self.blobs)
                .await?;
            report.candidates += 1;
            record(report, &mut health, &claim.sha256, outcome)?;
        }
        let stale = staging::stale(&self.blobs, policy, &self.staging_skip).await?;
        let mut failed = HashSet::new();
        let deleted = staging::delete(&self.blobs, stale, report, &mut health, &mut failed).await;
        self.staging_skip = failed;
        deleted?;
        let cursor = &mut self.derived_cursor;
        orphans::sweep(&self.blobs, policy, cursor, report, &mut health).await
    }

    /// What the next sweep would touch, deleting nothing. The candidate
    /// scan still renews the old claims it finds referenced (which only
    /// delays their release, see `liberty-store/src/assets/gc.rs`).
    pub async fn dry_run(&self) -> Result<GcDryRun, GcStopped> {
        let policy = self.policy;
        let batch = policy.batch.get();
        let abandoned = self
            .catalog
            .gc_abandoned(policy.delete_deadline, batch)
            .await?;
        let scan = self
            .catalog
            .gc_candidates(policy.grace, self.cursor.as_ref(), batch)
            .await?;
        let stale_staging = staging::stale(&self.blobs, policy, &self.staging_skip).await?;
        let orphans = orphans::find(&self.blobs, policy, self.derived_cursor.as_ref()).await?;
        Ok(GcDryRun {
            abandoned,
            unreferenced: scan.unreferenced,
            stale_staging,
            orphans,
        })
    }
}

/// Counts one release or resume; stops the sweep once the store counts as
/// down.
fn record(
    report: &mut GcReport,
    health: &mut StoreHealth,
    sha256: &Sha256Hex,
    outcome: Result<BlobGcVerdict, GcObjectsError<BlobError>>,
) -> Result<(), GcStopped> {
    let down = health.objects(outcome.as_ref().err());
    report.record(sha256, outcome);
    match down {
        Some(consecutive) => Err(GcStopped::BlobStoreUnavailable { consecutive }),
        None => Ok(()),
    }
}
