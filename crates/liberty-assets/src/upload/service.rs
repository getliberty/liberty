//! [`UploadService`]: one upload, from body stream to asset document.
//!
//! Images: the body is buffered (counted against `max_image_upload_bytes`
//! and the upload memory while it streams), sniffed and sized from its
//! headers, its metadata extracted on the compute pool, then claim → put →
//! `mark_stored` → document. Files: `upload/file.rs`. `prepare` stores the
//! bytes and builds the document; `commit` creates it through the
//! documents port, so a caller can admit the commit in between.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use liberty_core::{AssetId, Limits, ProjectId, UploadMemoryBelowImageCap};
use liberty_image::exec::{AssetMeta, ExecError};
use liberty_image::metadata::ImageMetadata;
use liberty_store::{DatasetHandle, ReadAccess};

use super::claim::{Claimed, Waiting, claim_blob};
use super::metadata::image_metadata;
use super::provenance::{FieldSource, Supplied};
use super::stream::{UploadMemory, buffer_image};
use super::validate::{image_shape, wants};
use super::{
    BodyStream, MetadataSkipped, PreparedUpload, UploadCapacity, UploadKind, UploadOutcome,
    UploadRequest,
};
use crate::blob::{BlobKey, BlobStore, ContentDigests};
use crate::catalog::{AssetCatalog, AssetDocuments, BlobFacts, Uploader};
use crate::compute::ComputePool;
use crate::document::{AssetFields, ImageFacts, PublicCdnUrl, image_asset};
use crate::error::{AssetError, UnsupportedKind};

/// Uploads over the three ports.
#[derive(Debug)]
pub struct UploadService<B, C, D> {
    pub(super) blobs: B,
    pub(super) catalog: C,
    documents: D,
    pool: Arc<ComputePool>,
    pub(super) memory: UploadMemory,
    cdn: PublicCdnUrl,
    pub(super) limits: Limits,
    metadata_skipped: AtomicU64,
}

impl<B: BlobStore, C: AssetCatalog, D: AssetDocuments> UploadService<B, C, D> {
    /// A service over these ports, decoding on `pool`, writing document
    /// URLs under `cdn`, within `limits` (`assets` and `image`); refused
    /// when the upload memory cannot hold one largest image.
    pub fn new(
        blobs: B,
        catalog: C,
        documents: D,
        pool: Arc<ComputePool>,
        cdn: PublicCdnUrl,
        mut limits: Limits,
    ) -> Result<Self, UploadMemoryBelowImageCap> {
        let memory = UploadMemory::new(limits.assets.upload_memory_bytes);
        limits.assets.upload_memory_bytes = memory.capacity_bytes();
        limits.assets.check_upload_memory()?;
        Ok(Self {
            blobs,
            catalog,
            documents,
            pool,
            memory,
            cdn,
            limits,
            metadata_skipped: AtomicU64::new(0),
        })
    }

    /// Uploads `body` into `ds` as `who`: [`prepare`](Self::prepare), then
    /// [`commit`](Self::commit).
    pub async fn upload(
        &self,
        ds: &DatasetHandle,
        req: UploadRequest,
        body: BodyStream,
        who: &Uploader,
    ) -> Result<UploadOutcome, AssetError> {
        let prepared = self.prepare(ds, req, body).await?;
        self.commit(ds, prepared, who).await
    }

    /// Stores `body`'s bytes for `ds` and builds its asset document, or
    /// finds the one `ds` holds already (then no decode runs). Errors:
    /// [`AssetError::Unsupported`] (400), [`AssetError::TooLarge`] (413),
    /// [`AssetError::InvalidImage`] (422), [`AssetError::HashCollision`]
    /// (409), [`AssetError::IdMismatch`] (import provenance),
    /// [`AssetError::Busy`] (503), [`AssetError::BodyRead`] (the body
    /// failed to arrive, 400), and failures of the ports.
    pub async fn prepare(
        &self,
        ds: &DatasetHandle,
        req: UploadRequest,
        body: BodyStream,
    ) -> Result<PreparedUpload, AssetError> {
        self.prepare_with(ds, req, body, Supplied).await
    }

    pub(super) async fn prepare_with(
        &self,
        ds: &DatasetHandle,
        mut req: UploadRequest,
        body: BodyStream,
        fields: impl FieldSource,
    ) -> Result<PreparedUpload, AssetError> {
        match req.kind {
            UploadKind::Image => self.prepare_image(ds, &mut req, body, fields).await,
            UploadKind::File => self.prepare_file(ds, &mut req, body, fields).await,
        }
    }

    /// Creates `prepared`'s document in `ds` as `who` unless it exists.
    /// An existing document goes through the same `createIfNotExists`, so
    /// `who`'s create grant is checked on it too: [`AssetError::Forbidden`]
    /// (403) when the grants refuse the document.
    pub async fn commit(
        &self,
        ds: &DatasetHandle,
        prepared: PreparedUpload,
        who: &Uploader,
    ) -> Result<UploadOutcome, AssetError> {
        let document = self
            .documents
            .create_if_missing(ds, prepared.document, who)
            .await?;
        Ok(UploadOutcome {
            document,
            metadata_skipped: prepared.metadata_skipped,
        })
    }

    /// What it holds at once without refusing an upload as busy.
    pub fn capacity(&self) -> UploadCapacity {
        UploadCapacity {
            memory_bytes: self.memory.capacity_bytes(),
            max_image_bytes: self.limits.assets.max_image_upload_bytes,
            max_file_buffer_bytes: self.file_buffer_bytes(),
            compute_slots: self.pool.capacity(),
        }
    }

    /// Images stored without their decoded metadata so far.
    pub fn metadata_skipped(&self) -> u64 {
        self.metadata_skipped.load(Ordering::Relaxed)
    }

    async fn prepare_image(
        &self,
        ds: &DatasetHandle,
        req: &mut UploadRequest,
        body: BodyStream,
        fields: impl FieldSource,
    ) -> Result<PreparedUpload, AssetError> {
        let max = self.limits.assets.max_image_upload_bytes;
        let body = buffer_image(body, max, &self.memory).await?;
        non_empty(&body.digests)?;
        let shape = image_shape(&body.bytes)?;
        let id = AssetId {
            kind: shape.kind,
            sha1: body.digests.sha1,
            extension: shape.extension.clone(),
        };
        req.verify_and_restore(&id, fields).await?;
        let project = &ds.scope.project;
        let blob = blob_facts(&body.digests, Some(shape.probe.clone()));
        if let Some(existing) = self.documents.find(ds, &id, ReadAccess::All).await? {
            // The dataset has this asset: no decode, but the claim still
            // keeps the blob (and stores it after a crashed put). The
            // document is not the caller's until `commit` checks its grants.
            self.store(project, &blob, &body.bytes).await?;
            return Ok(PreparedUpload {
                document: existing,
                metadata_skipped: None,
            });
        }
        let (decoded, metadata_skipped) =
            self.metadata(req, &id, &shape.probe, &body.bytes).await?;
        let facts = decoded.as_ref().map_or(
            ImageFacts::Header {
                dimensions: shape.dimensions,
                has_alpha: shape.probe.has_alpha,
            },
            ImageFacts::Decoded,
        );
        self.store(project, &blob, &body.bytes).await?;
        let fields = self.fields(
            ds,
            req,
            &id,
            shape.probe.format.content_type(),
            &body.digests,
        );
        Ok(PreparedUpload {
            document: image_asset(&fields, facts),
            metadata_skipped,
        })
    }

    /// The decoded metadata of a rasterisable image, or why its decode was
    /// refused for size (counted and logged); `(None, None)` for SVG or when
    /// import provenance supplies the exported metadata (plan Q10: zero
    /// image decodes).
    async fn metadata(
        &self,
        req: &UploadRequest,
        id: &AssetId,
        probe: &AssetMeta,
        bytes: &bytes::Bytes,
    ) -> Result<(Option<ImageMetadata>, Option<MetadataSkipped>), AssetError> {
        if req.provenance.is_some() || !probe.format.is_decodable() {
            return Ok((None, None));
        }
        let wants = wants(&req.params.meta);
        let max_pixels = self.limits.image.max_input_pixels;
        match image_metadata(&self.pool, probe, bytes.clone(), wants, max_pixels).await? {
            Ok(metadata) => {
                if let Some(issue) = &metadata.exif_issue {
                    tracing::warn!(asset = %id, %issue, "EXIF fields left out of the metadata");
                }
                Ok((Some(metadata), None))
            }
            Err(reason) => Ok((None, Some(self.skipped(id, reason)))),
        }
    }

    /// Claims an image's blob and, on a new claim, puts its bytes and
    /// marks them stored.
    async fn store(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        bytes: &bytes::Bytes,
    ) -> Result<(), AssetError> {
        if self.claim(project, blob, Waiting::Buffered).await? == Claimed::Put {
            let key = BlobKey::blob(&blob.sha256);
            self.blobs.put(&key, bytes.clone()).await?;
            self.catalog.mark_stored(project, &blob.sha256).await?;
        }
        Ok(())
    }

    pub(super) async fn claim(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        waiting: Waiting,
    ) -> Result<Claimed, AssetError> {
        claim_blob(&self.catalog, project, blob, &self.limits, waiting).await
    }

    pub(super) fn fields<'a>(
        &self,
        ds: &DatasetHandle,
        req: &'a UploadRequest,
        id: &'a AssetId,
        mime_type: &'a str,
        digests: &ContentDigests,
    ) -> AssetFields<'a> {
        AssetFields {
            id,
            mime_type,
            size: digests.size,
            location: self.cdn.locate(id, &ds.scope),
            params: &req.params,
            exported: req.provenance.as_ref().map(|p| &p.fields),
        }
    }

    /// Counts and logs an image stored without its decoded metadata.
    fn skipped(&self, id: &AssetId, reason: ExecError) -> MetadataSkipped {
        self.metadata_skipped.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(asset = %id, %reason, "image stored without decoded metadata");
        MetadataSkipped { reason }
    }
}

/// An empty body is refused (400).
pub(super) fn non_empty(digests: &ContentDigests) -> Result<(), AssetError> {
    if digests.size == 0 {
        return Err(AssetError::Unsupported(UnsupportedKind::EmptyBody));
    }
    Ok(())
}

pub(super) fn blob_facts(digests: &ContentDigests, probe: Option<AssetMeta>) -> BlobFacts {
    BlobFacts {
        sha256: digests.sha256,
        sha1: digests.sha1,
        size: digests.size,
        probe,
    }
}
