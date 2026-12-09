//! Verified blob storage for mirrored asset documents: verifies SHA-1 and
//! optional byte size against the source document's metadata, probes image
//! headers for CDN transform parity, deduplicates against `AssetCatalog`,
//! and stores bytes through the shared `claim_blob` protocol.

use bytes::Bytes;
use liberty_core::{Limits, ProjectId, Sha1Hex};

use super::claim::{Claimed, Waiting, claim_blob};
use super::request::UploadKind;
use super::service::{blob_facts, non_empty};
use super::validate::image_shape;
use crate::blob::{BlobKey, BlobStore, ContentDigests};
use crate::catalog::AssetCatalog;
use crate::error::AssetError;

/// Outcome of storing one verified mirror asset binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorBlobOutcome {
    /// Bytes were uploaded to the blob store and marked stored.
    Stored,
    /// The blob was already present in storage; claim refreshed without re-upload.
    Deduplicated,
}

/// Why a downloaded mirror asset binary was refused before storage.
#[derive(Debug, thiserror::Error)]
pub enum MirrorBlobError {
    /// Downloaded bytes' SHA-1 did not match the asset document's `sha1hash`.
    #[error("downloaded asset SHA-1 did not match document metadata")]
    Sha1Mismatch,
    /// Downloaded byte count did not match the asset document's `size`.
    #[error("downloaded asset byte size did not match document metadata")]
    SizeMismatch,
    /// Validation, claiming, or object-store failure.
    #[error(transparent)]
    Asset(#[from] AssetError),
}

/// Returns `true` when `project` already holds a stored blob for `expected_sha1`
/// matching `expected_size` (and carrying image header probe facts for images).
pub async fn has_mirror_blob<C: AssetCatalog>(
    catalog: &C,
    project: &ProjectId,
    kind: UploadKind,
    expected_sha1: &Sha1Hex,
    expected_size: Option<u64>,
) -> Result<bool, AssetError> {
    let Some(existing) = catalog.blob_by_sha1(project, expected_sha1).await? else {
        return Ok(false);
    };
    let size_ok = expected_size.is_none_or(|size| size == existing.size);
    let probe_ok = match kind {
        UploadKind::Image => existing.probe.is_some(),
        UploadKind::File => true,
    };
    Ok(size_ok && probe_ok)
}

/// Verifies `digests` against the mirrored document's `expected_sha1` and
/// optional `expected_size`, probes image headers when `kind == UploadKind::Image`,
/// claims the blob in `catalog`, and stores `bytes` in `blobs` when new.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit typed inputs for verified mirror blob storage"
)]
pub async fn store_mirror_blob<B: BlobStore, C: AssetCatalog>(
    blobs: &B,
    catalog: &C,
    project: &ProjectId,
    kind: UploadKind,
    expected_sha1: Sha1Hex,
    expected_size: Option<u64>,
    digests: ContentDigests,
    bytes: Bytes,
    limits: &Limits,
) -> Result<MirrorBlobOutcome, MirrorBlobError> {
    non_empty(&digests)?;
    if digests.sha1 != expected_sha1 {
        return Err(MirrorBlobError::Sha1Mismatch);
    }
    if expected_size.is_some_and(|size| size != digests.size) {
        return Err(MirrorBlobError::SizeMismatch);
    }
    let probe = match kind {
        UploadKind::Image => Some(image_shape(&bytes)?.probe),
        UploadKind::File => None,
    };
    let blob = blob_facts(&digests, probe);
    match claim_blob(catalog, project, &blob, limits, Waiting::Buffered).await? {
        Claimed::Put => {
            let key = BlobKey::blob(&blob.sha256);
            blobs.put(&key, bytes).await.map_err(AssetError::from)?;
            catalog
                .mark_stored(project, &blob.sha256)
                .await
                .map_err(AssetError::from)?;
            Ok(MirrorBlobOutcome::Stored)
        }
        Claimed::Stored => Ok(MirrorBlobOutcome::Deduplicated),
    }
}
