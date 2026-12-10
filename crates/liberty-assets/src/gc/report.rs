//! [`GcReport`]: what one sweep did, counted per outcome, with every
//! failure kept (its blob or key and its cause), never dropped; and
//! [`GcError`]: a sweep that stopped, with what it did before.

use liberty_core::Sha256Hex;

use crate::blob::{BlobError, BlobKey};
use crate::catalog::{BlobGcVerdict, CatalogError, GcObjectsError};

/// What one sweep did ([`super::GcSweeper::sweep`]).
#[derive(Debug, Default)]
pub struct GcReport {
    /// Unreferenced claims the candidate scan returned that were released
    /// or tried (a catalog failure on one stops the sweep before counting
    /// it).
    pub candidates: u64,
    /// Abandoned deletions the sweep took up (`gc_resume`), counted the
    /// same way.
    pub abandoned: u64,
    /// What happened to each candidate and each abandoned deletion whose
    /// objects were not left in place by a failure.
    pub verdicts: GcVerdictCounts,
    /// Blobs whose objects could not be deleted: each stays marked in the
    /// catalog and a later sweep resumes it.
    pub object_failures: Vec<GcObjectFailure>,
    /// Stale staging objects deleted.
    pub staging_deleted: u64,
    /// Stale staging objects whose delete failed: still listed next sweep.
    pub staging_failures: Vec<StagingFailure>,
    /// Sources whose original is gone and whose derivatives were deleted.
    pub orphans_deleted: u64,
    /// Sources whose orphan check or derivative delete failed: listed
    /// again on the next pass over the derived objects.
    pub orphan_failures: Vec<OrphanFailure>,
    /// The candidate scan reached the end of the catalog; the next sweep
    /// starts again from the oldest claim.
    pub scan_wrapped: bool,
}

impl GcReport {
    /// Counts one release or resume.
    pub(super) fn record(
        &mut self,
        sha256: &Sha256Hex,
        outcome: Result<BlobGcVerdict, GcObjectsError<BlobError>>,
    ) {
        match outcome {
            Ok(verdict) => self.verdicts.add(verdict),
            Err(cause) => self.object_failures.push(GcObjectFailure {
                sha256: *sha256,
                cause,
            }),
        }
    }

    /// Every failure this sweep recorded and kept going after.
    pub fn failures(&self) -> usize {
        self.object_failures.len() + self.staging_failures.len() + self.orphan_failures.len()
    }
}

/// How many releases or resumes ended in each [`BlobGcVerdict`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GcVerdictCounts {
    /// Objects and row deleted.
    pub deleted: u64,
    /// Claim released; another project still claims the blob.
    pub released: u64,
    /// An asset document names it again: kept.
    pub referenced: u64,
    /// Claimed again within the grace period: kept.
    pub recently_claimed: u64,
    /// Another sweeper got there first.
    pub missing: u64,
}

impl GcVerdictCounts {
    fn add(&mut self, verdict: BlobGcVerdict) {
        let count = match verdict {
            BlobGcVerdict::Deleted => &mut self.deleted,
            BlobGcVerdict::Released => &mut self.released,
            BlobGcVerdict::Referenced => &mut self.referenced,
            BlobGcVerdict::RecentlyClaimed => &mut self.recently_claimed,
            BlobGcVerdict::Missing => &mut self.missing,
        };
        *count += 1;
    }
}

/// A blob whose objects were not deleted.
#[derive(Debug)]
pub struct GcObjectFailure {
    /// The blob.
    pub sha256: Sha256Hex,
    /// Why: the store failed, or the delete missed the deadline.
    pub cause: GcObjectsError<BlobError>,
}

/// A stale staging object whose delete failed.
#[derive(Debug)]
pub struct StagingFailure {
    /// The staging key.
    pub key: BlobKey,
    /// The store's error.
    pub cause: BlobError,
}

/// A derivative source whose orphan check or delete failed.
#[derive(Debug)]
pub struct OrphanFailure {
    /// The source.
    pub source: Sha256Hex,
    /// The store's error.
    pub cause: BlobError,
}

/// A sweep that stopped early: the catalog or the staging listing failed,
/// or the blob store is down.
/// `partial` holds what it did before.
#[derive(Debug, thiserror::Error)]
#[error("blob garbage collection stopped: {cause}")]
pub struct GcError {
    /// What the sweep did before it stopped.
    pub partial: Box<GcReport>,
    /// Why it stopped.
    pub cause: GcStopped,
}

/// Why a sweep stopped.
#[derive(Debug, thiserror::Error)]
pub enum GcStopped {
    /// The asset catalog failed.
    #[error("the asset catalog failed: {0}")]
    Catalog(#[from] CatalogError),
    /// Listing stale staging objects failed.
    #[error("listing stale staging uploads failed: {0}")]
    StagingList(BlobError),
    /// Listing the derivative sources failed.
    #[error("listing derivatives failed: {0}")]
    Derived(BlobError),
    /// A dry run could not check whether a derivative source is stored.
    #[error("checking whether blobs/{sha256}, a source of derivatives, is stored failed: {cause}")]
    OrphanCheck {
        /// The source checked.
        sha256: Sha256Hex,
        /// The store's error.
        cause: BlobError,
    },
    /// `consecutive` deletes in a row timed out or found the store
    /// unavailable: the rest would only wait out their deadlines. The
    /// failed blobs stay marked; a later sweep resumes them.
    #[error(
        "the blob store looks down: {consecutive} deletes in a row timed out or failed to reach it; \
         check the store (LIBERTY_BLOB_URL), the next sweep resumes"
    )]
    BlobStoreUnavailable {
        /// Deletes that failed in a row.
        consecutive: u32,
    },
}
