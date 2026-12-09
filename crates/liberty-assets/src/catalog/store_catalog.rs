//! [`StoreAssetCatalog`]: [`AssetCatalog`] over `liberty-store`'s asset
//! tables (`AssetBlobs`; all SQL and the lock protocol live there). This
//! adapter only translates: header facts to and from their stored JSON
//! (`probe_json`). The outcomes are the store's own types. Each call is the
//! one store call it wraps.

use std::time::Duration;

use liberty_core::{GcGrace, ProjectId, Sha1Hex, Sha256Hex};
use liberty_store::{
    AssetBlobs, BlobClaim, BlobGcVerdict, GcClaim, GcCursor, GcObjectsError, GcOutcome, GcScan,
    NewBlob, Store, StoredBlob,
};

use super::port::{AssetCatalog, BlobFacts};
use super::{CatalogError, probe_json};
use crate::blob::{BlobDeleter, BlobError};

/// The asset catalog of a [`Store`].
#[derive(Debug, Clone)]
pub struct StoreAssetCatalog {
    store: Store,
}

impl StoreAssetCatalog {
    /// The catalog in `store`.
    pub const fn new(store: Store) -> Self {
        Self { store }
    }

    fn blobs(&self) -> AssetBlobs<'_> {
        self.store.catalog().asset_blobs()
    }
}

impl AssetCatalog for StoreAssetCatalog {
    type Cursor = GcCursor;

    async fn claim(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        gc_delete_deadline: Duration,
    ) -> Result<BlobClaim, CatalogError> {
        let probe = blob
            .probe
            .as_ref()
            .map(probe_json::encode)
            .transpose()
            .map_err(|source| CatalogError::Probe {
                sha256: blob.sha256,
                source,
            })?;
        let new = NewBlob {
            sha256: blob.sha256,
            sha1: blob.sha1,
            size: blob.size,
            probe: probe.as_deref(),
        };
        Ok(self
            .blobs()
            .claim(project, &new, gc_delete_deadline)
            .await?)
    }

    async fn mark_stored(
        &self,
        project: &ProjectId,
        sha256: &Sha256Hex,
    ) -> Result<(), CatalogError> {
        Ok(self.blobs().mark_stored(project, sha256).await?)
    }

    async fn blob_by_sha1(
        &self,
        project: &ProjectId,
        sha1: &Sha1Hex,
    ) -> Result<Option<BlobFacts>, CatalogError> {
        self.blobs()
            .by_sha1(project, sha1)
            .await?
            .as_ref()
            .map(blob_facts)
            .transpose()
    }

    async fn gc_candidates(
        &self,
        grace: GcGrace,
        after: Option<&GcCursor>,
        limit: u32,
    ) -> Result<GcScan<GcCursor>, CatalogError> {
        Ok(self.blobs().gc_candidates(grace, after, limit).await?)
    }

    async fn gc_abandoned(
        &self,
        deadline: Duration,
        limit: u32,
    ) -> Result<Vec<Sha256Hex>, CatalogError> {
        Ok(self.blobs().gc_abandoned(deadline, limit).await?)
    }

    async fn gc_release(
        &self,
        claim: &GcClaim,
        grace: GcGrace,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        let outcome = self
            .blobs()
            .gc_release(claim, grace, deadline, || {
                delete_objects.delete_blob(&claim.sha256)
            })
            .await;
        gc_outcome(outcome)
    }

    async fn gc_resume(
        &self,
        sha256: &Sha256Hex,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        let outcome = self
            .blobs()
            .gc_resume(sha256, deadline, || delete_objects.delete_blob(sha256))
            .await;
        gc_outcome(outcome)
    }
}

/// A stored blob as the port describes it; its probe decoded.
pub(super) fn blob_facts(blob: &StoredBlob) -> Result<BlobFacts, CatalogError> {
    let probe = blob
        .probe
        .as_deref()
        .map(probe_json::decode)
        .transpose()
        .map_err(|source| CatalogError::Probe {
            sha256: blob.sha256,
            source,
        })?;
    Ok(BlobFacts {
        sha256: blob.sha256,
        sha1: blob.sha1,
        size: blob.size,
        probe,
    })
}

fn gc_outcome(
    outcome: GcOutcome<BlobError>,
) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
    Ok(outcome?)
}
