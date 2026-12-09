//! The catalog ports: [`AssetCatalog`] (which blobs exist, who claimed
//! them last, which may be collected) and [`AssetDocuments`] (the asset
//! documents of a dataset).
//!
//! The claim and GC outcomes are `liberty-store`'s own types
//! ([`BlobClaim`], [`GcClaim`], [`GcScan`], [`BlobGcVerdict`],
//! [`GcObjectsError`]): one home each, so the adapter passes them through
//! and a fake catalog answers in the same terms.

use std::future::Future;
use std::time::Duration;

use liberty_core::{ApiVersion, AssetId, GcGrace, ProjectId, Sha1Hex, Sha256Hex};
use liberty_image::exec::AssetMeta;
use liberty_store::{
    Author, BlobClaim, BlobGcVerdict, DatasetHandle, GcClaim, GcObjectsError, GcScan, ReadAccess,
    WriteGrants,
};

use super::{CatalogError, DocumentsError};
use crate::blob::{BlobDeleter, BlobError};
use crate::document::AssetDocument;

/// What the catalog knows about one stored blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobFacts {
    /// Its storage key digest.
    pub sha256: Sha256Hex,
    /// Its wire id digest.
    pub sha1: Sha1Hex,
    /// Its size in bytes.
    pub size: u64,
    /// Image header facts (format, dimensions, orientation), so serving
    /// can plan a transform without reading the bytes; `None` for a file
    /// upload, whose bytes are no image we read.
    pub probe: Option<AssetMeta>,
}

/// Blob rows, per-project claims and garbage collection (all SQL lives in
/// `liberty-store`; the protocol: `liberty-store/src/assets/blobs.rs`).
/// An upload runs `claim` → put (on [`BlobClaim::New`]) → `mark_stored` →
/// document commit.
pub trait AssetCatalog: Send + Sync + 'static {
    /// Where a GC scan resumes: opaque to the sweeper, which only passes
    /// [`GcScan::next`] back (the store's keyset position).
    type Cursor: Clone + Send + Sync;

    /// `project` claims `blob` under the blob's lock; a deletion abandoned
    /// for twice `gc_delete_deadline` is taken over ([`BlobClaim::New`]).
    fn claim(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        gc_delete_deadline: Duration,
    ) -> impl Future<Output = Result<BlobClaim, CatalogError>> + Send;

    /// Records that the bytes of `sha256` are stored (after the put that
    /// followed [`BlobClaim::New`]).
    /// Refused unless `project` still claims the blob.
    fn mark_stored(
        &self,
        project: &ProjectId,
        sha256: &Sha256Hex,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;

    /// The stored blob with this SHA-1, if `project` claims it.
    fn blob_by_sha1(
        &self,
        project: &ProjectId,
        sha1: &Sha1Hex,
    ) -> impl Future<Output = Result<Option<BlobFacts>, CatalogError>> + Send;

    /// Scans up to `limit` claims older than `grace`, after `after`, and
    /// returns the unreferenced ones.
    fn gc_candidates(
        &self,
        grace: GcGrace,
        after: Option<&Self::Cursor>,
        limit: u32,
    ) -> impl Future<Output = Result<GcScan<Self::Cursor>, CatalogError>> + Send;

    /// Up to `limit` blobs whose deletion was abandoned (marked longer
    /// than twice `deadline` ago): finish each with `gc_resume`.
    fn gc_abandoned(
        &self,
        deadline: Duration,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Sha256Hex>, CatalogError>> + Send;

    /// Releases `claim` if, under the blob's lock, it is still old and
    /// unreferenced; when no project claims the blob any more, deletes its
    /// objects with `delete_objects` (no lock held, cancelled after
    /// `deadline`), then its row.
    fn gc_release(
        &self,
        claim: &GcClaim,
        grace: GcGrace,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> impl Future<Output = Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError>>
    + Send;

    /// Finishes an abandoned deletion ([`AssetCatalog::gc_abandoned`]) as
    /// `gc_release` does.
    fn gc_resume(
        &self,
        sha256: &Sha256Hex,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> impl Future<Output = Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError>>
    + Send;
}

/// The result of creating an asset document that may exist already.
#[derive(Debug, Clone)]
pub enum Created {
    /// The document was created.
    New(AssetDocument),
    /// The document existed (same bytes uploaded before); returned as
    /// stored.
    Existing(AssetDocument),
}

/// Who creates an asset document, and at which API version: the commit's
/// author and the write grants the commit enforces on the document (the
/// caller's, resolved by the endpoint as for any other write). Human
/// review: auth.
#[derive(Debug, Clone)]
pub struct Uploader {
    /// The transaction's author (`txn_log.author`, listener events).
    pub author: Author,
    /// The caller's compiled write grants in the dataset.
    pub write_grants: WriteGrants,
    /// The upload request's API version (the commit's policies).
    pub api_version: ApiVersion,
}

/// The asset documents of a dataset.
pub trait AssetDocuments: Send + Sync + 'static {
    /// The asset document `id` in `ds`, if `access` may read it.
    fn find(
        &self,
        ds: &DatasetHandle,
        id: &AssetId,
        access: ReadAccess,
    ) -> impl Future<Output = Result<Option<AssetDocument>, DocumentsError>> + Send;

    /// Creates `doc` in `ds` as `uploader` unless a document with its id
    /// exists (one idempotent create through the commit path, refused with
    /// [`DocumentsError::Forbidden`] when the grants do not allow it).
    fn create_if_missing(
        &self,
        ds: &DatasetHandle,
        doc: AssetDocument,
        uploader: &Uploader,
    ) -> impl Future<Output = Result<Created, DocumentsError>> + Send;
}
