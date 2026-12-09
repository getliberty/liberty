//! The file path of [`UploadService`]: the body streams to a staging key
//! (counted against `max_file_upload_bytes`, its part buffers held under
//! the upload memory until it is staged), then claim → promote →
//! `mark_stored`, and the document is built. A refused or failed upload
//! leaves no staging object behind, except where a delete fails (logged;
//! the GC removes the object).

use liberty_core::{AssetId, AssetKind, Extension};
use liberty_store::DatasetHandle;

use super::claim::{Claimed, Waiting};
use super::provenance::FieldSource;
use super::service::{UploadService, blob_facts, non_empty};
use super::stream::{file_body, stored_body_error};
use super::validate::{file_type, mime_for_extension};
use super::{AssetProvenance, BodyStream, ExpectedAssetId, PreparedUpload, UploadRequest};
use crate::blob::{BlobStore, StagedBlob};
use crate::catalog::{AssetCatalog, AssetDocuments};
use crate::document::file_asset;
use crate::error::AssetError;

/// Resolves `(mime_type, extension)` for a file upload:
/// - HTTP uploads (`provenance: None`) always use [`file_type`].
/// - Provenance uploads ([`ExpectedAssetId::Exact`] or
///   [`ExpectedAssetId::Rehash`]) of an [`AssetKind::File`] keep
///   `expected.extension` authoritative (raw file bytes cannot determine an
///   extension and `@sanity/export` strips `extension` and `mimeType` from
///   `assets.json`), still verifying `AssetKind::File` (and, for `Exact`, the
///   `sha1`); when `declared_type` is absent, `mime_type` is inferred from
///   that extension via [`mime_for_extension`].
fn resolve_file_type(req: &UploadRequest) -> (String, Extension) {
    let declared = req.declared_type.as_ref();
    match &req.provenance {
        Some(AssetProvenance {
            expected: ExpectedAssetId::Exact(expected) | ExpectedAssetId::Rehash(expected),
            ..
        }) if expected.kind == AssetKind::File => {
            let extension = expected.extension.clone();
            let mime_type = declared.map_or_else(
                || mime_for_extension(&extension).to_owned(),
                |mime| mime.essence_str().to_owned(),
            );
            (mime_type, extension)
        }
        _ => file_type(declared, req.effective_filename()),
    }
}

impl<B: BlobStore, C: AssetCatalog, D: AssetDocuments> UploadService<B, C, D> {
    pub(super) async fn prepare_file(
        &self,
        ds: &DatasetHandle,
        req: &mut UploadRequest,
        body: BodyStream,
        fields: impl FieldSource,
    ) -> Result<PreparedUpload, AssetError> {
        let max = self.limits.assets.max_file_upload_bytes;
        let body = file_body(body, &self.memory, self.file_buffer_bytes());
        let staged = StagedBlob::write(&self.blobs, body, max)
            .await
            .map_err(stored_body_error)?;
        let digests = staged.digests().clone();
        if let Err(error) = non_empty(&digests) {
            self.discard(staged).await;
            return Err(error);
        }
        let (mime_type, extension) = resolve_file_type(req);
        let id = AssetId {
            kind: AssetKind::File,
            sha1: digests.sha1,
            extension,
        };
        if let Err(error) = req.verify_and_restore(&id, fields).await {
            self.discard(staged).await;
            return Err(error);
        }
        let project = &ds.scope.project;
        let blob = blob_facts(&digests, None);
        match self.claim(project, &blob, Waiting::Staged).await {
            Ok(Claimed::Put) => {
                if let Err(failed) = staged.promote(&self.blobs).await {
                    self.discard(*failed.staged).await;
                    return Err(AssetError::Blob(failed.error));
                }
                self.catalog.mark_stored(project, &blob.sha256).await?;
            }
            Ok(Claimed::Stored) => self.discard(staged).await,
            Err(error) => {
                self.discard(staged).await;
                return Err(error);
            }
        }
        let fields = self.fields(ds, req, &id, &mime_type, &digests);
        Ok(PreparedUpload {
            document: file_asset(&fields),
            metadata_skipped: None,
        })
    }

    /// The most upload memory one file body holds: the blob store's
    /// `put_stream` buffer, at most the whole upload memory (a smaller
    /// memory lets such a body stream alone instead of refusing it).
    pub(super) fn file_buffer_bytes(&self) -> u64 {
        B::PUT_STREAM_BUFFER_BYTES.min(self.memory.capacity_bytes())
    }

    /// Deletes a staged upload that is not needed. A failed delete does not
    /// fail the upload: the object is unreachable and the GC removes it
    /// after `staging_max_age`; it is logged with its cause.
    async fn discard(&self, staged: StagedBlob) {
        let key = staged.key().clone();
        if let Err(error) = staged.discard(&self.blobs).await {
            tracing::warn!(key = key.as_str(), %error, "staged upload not deleted; GC will");
        }
    }
}
