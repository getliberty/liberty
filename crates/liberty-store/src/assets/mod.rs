//! The asset catalog in SQL: blob rows, claims under the per-blob lock,
//! lookups and garbage-collection queries (M4 Task A6; human review).

mod blobs;
mod claim;
mod dataset_settings;
mod gc;
mod gc_release;
mod lookup;

pub use blobs::{AssetBlobs, BlobLockKey, NewBlob, StoredBlob, blob_lock_key};
pub(crate) use blobs::{interval, sha256_column};
pub use claim::BlobClaim;
pub use dataset_settings::{AssetAccess, AssetAccessError};
pub(crate) use gc::release_claim_for_purge;
pub use gc::{GcClaim, GcCursor, GcScan};
pub use gc_release::{BlobGcVerdict, GcObjectsError, GcOutcome};
pub use lookup::{AssetDocumentFacts, AssetLookup, AssetPresence};
