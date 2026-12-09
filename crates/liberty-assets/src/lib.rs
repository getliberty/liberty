//! The asset service: uploads, CDN serving, transform caching and blob
//! garbage collection, over three ports (ports and adapters).
//!
//! The pure image engine is `liberty-image`; this crate does the I/O
//! around it.
//!
//! # Ports (traits) and their adapters
//!
//! - [`BlobStore`] (bytes by content key; `blob/`): `blobs/<sha256>`,
//!   `derived/<source sha256>/<cache key>`, `blobs/.staging/<uuid>`.
//!   Adapter: `object_store` (S3/RustFS, local filesystem, in-memory).
//! - [`AssetCatalog`] (blob rows, claims, header facts, GC candidates;
//!   `catalog/`). Adapter over `liberty-store` (all SQL stays there).
//! - [`AssetDocuments`] (find an asset document, create it if missing;
//!   `catalog/`). Adapter: lookup over the store's read path, creation
//!   over the commit path.
//!
//! # Services
//!
//! - [`UploadService`] (`upload/`): stream → hash → sniff → limits →
//!   metadata → claim → blob put → `mark_stored` → document
//!   ([`UploadOutcome`]); [`UploadCapacity`] is what it holds at once
//!   without refusing as busy.
//! - [`ServeService`] (`serve/`): CDN path → asset → prepare → cache →
//!   execute → typed [`AssetResponse`] ([`ServeOutcome`]); no axum types.
//! - `cache/` (in-process L1 + object-store L2), `compute/` (bounded CPU
//!   pool that sheds), `gc/` (blob and derivative sweeper), `document/`
//!   (asset document builders).
//!
//! Every failure is an [`AssetError`]; `liberty-api` maps it onto the
//! wire error table.
//!
//! # Invariants
//!
//! - Object keys come only from validated hex digests and our own cache
//!   keys, never from a client string.
//! - Serving checks that the asset document exists in the dataset the URL
//!   names; a blob shared with another dataset is not enough.
//! - Import provenance (`UploadRequest::provenance`) shares the single upload
//!   path and asset document builder, skips image decoding, refuses id
//!   mismatches before storing bytes, and can never override
//!   [`SERVER_OWNED_ASSET_FIELDS`].
//! - Budgets come from `liberty_core::Limits::DEFAULT.assets` and
//!   `.image`; no literal copies.
//!
//! # Testing
//!
//! `cargo nextest run -p liberty-assets`; services are tested on
//! in-memory fakes of the ports.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod blob;
mod cache;
mod catalog;
mod compute;
mod document;
mod error;
mod gc;
mod serve;
mod upload;

pub use blob::{
    BackendKind, BlobBody, BlobConfig, BlobConfigError, BlobDeleter, BlobError, BlobKey,
    BlobPrefix, BlobStore, ByteRange, ContentDigests, ContentHasher, DerivedCursor, DerivedSources,
    ObjectStoreBlobs, PromoteError, StagedBlob, StaleStaging, Stored, TooLarge, WireHasher,
};
pub use cache::{CacheCounters, CacheSource, Cached, TransformCache, TransformKey};
pub use catalog::{
    AssetCatalog, AssetDocuments, BlobClaim, BlobFacts, BlobGcVerdict, CatalogError, Created,
    DocumentsError, GcClaim, GcObjectsError, GcScan, ProbeError, StoreAssetCatalog,
    StoreAssetDocuments, Uploader,
};
pub use compute::{Admitted, ComputePool, DecodeMemoryBelowOneDecode};
pub use document::{AssetDocument, PublicCdnUrl, PublicCdnUrlError};
pub use error::{AssetError, UnsupportedKind};
pub use gc::{
    GcDryRun, GcError, GcObjectFailure, GcPolicy, GcReport, GcStopped, GcSweeper, GcVerdictCounts,
    OrphanFailure, StagingFailure, deleter_store, gc_transport_limits,
};
pub use serve::{
    AssetLocation, AssetLocator, AssetResponse, CdnQuery, CdnTarget, Conditional, ContentSource,
    Delivery, Naming, Negotiation, Representation, ResponseHeaders, Revalidated, ServeCounters,
    ServeHeaderError, ServeOutcome, ServePolicy, ServeRequest, ServeService, StoredAsset,
    Validators, derived_etag, original_etag,
};
pub use upload::{
    AssetProvenance, BodyStream, ExpectedAssetId, ExportedAssetFields, MetadataSkipped,
    MirrorBlobError, MirrorBlobOutcome, PreparedUpload, SERVER_OWNED_ASSET_FIELDS, UploadCapacity,
    UploadKind, UploadOutcome, UploadRequest, UploadService, has_mirror_blob, store_mirror_blob,
};

// Layering edges declared before first use; delete a line once the crate uses that dependency.
use serde_json as _;
