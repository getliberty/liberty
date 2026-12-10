//! An in-memory [`AssetCatalog`] that follows the store's protocol
//! (`liberty-store/src/assets/{claim,gc,gc_release}.rs`): per-project
//! claims; new rows unstored until `mark_stored`, which needs the claim;
//! a claim of a marked row answers `Deleting` until the mark is abandoned
//! (twice the deadline), then takes it over; a keyset candidate scan that
//! renews referenced claims; a release re-checked under the blob's lock
//! (here one mutex); object deletes outside the lock with the deadline
//! counted from the mark; the row deleted only if it still carries the
//! mark; abandoned marks oldest first. Time is a manual clock, so grace
//! periods need no sleeping. The store's own interleaving tests prove the
//! SQL; these prove the sweeper drives the protocol.
//!
//! Hooks inject what another node does at a chosen point of a release.
//! The one fake of the catalog ports: the GC and upload tests share it,
//! and [`FakeDocuments`] feeds the liveness check as the store's asset
//! documents do.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use liberty_assets::{
    AssetCatalog, BlobClaim, BlobDeleter, BlobError, BlobFacts, BlobGcVerdict, CatalogError,
    GcClaim, GcObjectsError, GcScan,
};
use liberty_core::{GcGrace, ProjectId, Sha1Hex, Sha256Hex};
use liberty_store::StoreError;
use tokio::sync::Barrier;
use tokio::time::Instant;

use super::catalog_state::{FakeCursor, Hook, Mark, State};

/// The catalog, shared by every sweeper of one test (every "node").
#[derive(Clone, Default)]
pub(crate) struct FakeCatalog {
    state: Arc<Mutex<State>>,
    /// When set, each scan waits here after reading, so two sweepers both
    /// scan before either releases.
    scan_barrier: Option<Arc<Barrier>>,
}

impl FakeCatalog {
    pub(crate) fn with_scan_barrier(barrier: Arc<Barrier>) -> Self {
        Self {
            scan_barrier: Some(barrier),
            ..Self::default()
        }
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("catalog lock")
    }

    /// Moves the clock forward.
    pub(crate) fn advance(&self, by: Duration) {
        self.state().now += by;
    }

    /// Runs before each release's re-check.
    pub(crate) fn before_release(&self, hook: Hook) {
        self.state().before_release = Some(hook);
    }

    /// Runs after each mark, before the objects are deleted.
    pub(crate) fn after_mark(&self, hook: Hook) {
        self.state().after_mark = Some(hook);
    }

    /// Whether the catalog still has a row for `sha256`.
    pub(crate) fn has_row(&self, sha256: &Sha256Hex) -> bool {
        self.state().rows.contains_key(sha256)
    }

    /// Whether the row of `sha256` carries a deletion mark.
    pub(crate) fn is_marked(&self, sha256: &Sha256Hex) -> bool {
        self.state()
            .rows
            .get(sha256)
            .is_some_and(|row| row.deleting.is_some())
    }

    /// Steps 2 and 3 of a deletion: the objects outside the lock, given up
    /// one `deadline` after `started` (read before the mark), then the row
    /// if it still carries `mark`.
    async fn delete_marked(
        &self,
        sha256: &Sha256Hex,
        (mark, started): (Mark, Instant),
        deadline: Duration,
        deleter: &dyn BlobDeleter,
    ) -> Result<BlobGcVerdict, GcObjectsError<BlobError>> {
        self.state().after_mark(sha256);
        let give_up_at = started + deadline;
        if Instant::now() >= give_up_at {
            return Err(GcObjectsError::TimedOut);
        }
        match tokio::time::timeout_at(give_up_at, deleter.delete_blob(sha256)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(GcObjectsError::Failed(error)),
            Err(_elapsed) => return Err(GcObjectsError::TimedOut),
        }
        Ok(self.state().delete_row(sha256, mark))
    }
}

/// A store failure, as the catalog adapter would report one.
fn injected(sha256: &Sha256Hex) -> CatalogError {
    CatalogError::Store(StoreError::InvalidStoredValue {
        column: "asset_claims",
        value: sha256.to_string(),
        reason: "injected catalog failure".to_owned(),
    })
}

impl AssetCatalog for FakeCatalog {
    type Cursor = FakeCursor;

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn claim(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        gc_delete_deadline: Duration,
    ) -> Result<BlobClaim, CatalogError> {
        Ok(self.state().claim_blob(project, blob, gc_delete_deadline)?)
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn mark_stored(
        &self,
        project: &ProjectId,
        sha256: &Sha256Hex,
    ) -> Result<(), CatalogError> {
        if self.state().mark_stored(project, sha256) {
            Ok(())
        } else {
            Err(CatalogError::Store(StoreError::BlobNotClaimed {
                sha256: *sha256,
            }))
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn blob_by_sha1(
        &self,
        project: &ProjectId,
        sha1: &Sha1Hex,
    ) -> Result<Option<BlobFacts>, CatalogError> {
        let state = self.state();
        Ok(state
            .rows
            .iter()
            .filter(|(sha256, row)| {
                row.stored && state.claims.contains_key(&(project.clone(), **sha256))
            })
            .filter_map(|(_, row)| row.facts.as_ref())
            .find(|facts| facts.sha1 == *sha1)
            .cloned())
    }

    async fn gc_candidates(
        &self,
        grace: GcGrace,
        after: Option<&FakeCursor>,
        limit: u32,
    ) -> Result<GcScan<FakeCursor>, CatalogError> {
        let scan = self.state().scan(grace, after, limit);
        if let Some(barrier) = &self.scan_barrier {
            barrier.wait().await;
        }
        Ok(scan)
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the port is async; the fake answers at once"
    )]
    async fn gc_abandoned(
        &self,
        deadline: Duration,
        limit: u32,
    ) -> Result<Vec<Sha256Hex>, CatalogError> {
        Ok(self.state().abandoned(deadline, limit))
    }

    async fn gc_release(
        &self,
        claim: &GcClaim,
        grace: GcGrace,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        let started = Instant::now();
        let mark = {
            let mut state = self.state();
            if state.fail_release_of == Some(claim.sha256) {
                state.fail_release_of = None;
                return Err(injected(&claim.sha256));
            }
            match state.release(claim, grace) {
                Ok(mark) => mark,
                Err(kept) => return Ok(Ok(kept)),
            }
        };
        match mark {
            None => Ok(Ok(BlobGcVerdict::Released)),
            Some(mark) => Ok(self
                .delete_marked(&claim.sha256, (mark, started), deadline, delete_objects)
                .await),
        }
    }

    async fn gc_resume(
        &self,
        sha256: &Sha256Hex,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        let started = Instant::now();
        let mark = self.state().resume(sha256, deadline);
        match mark {
            None => Ok(Ok(BlobGcVerdict::Missing)),
            Some(mark) => Ok(self
                .delete_marked(sha256, (mark, started), deadline, delete_objects)
                .await),
        }
    }
}
