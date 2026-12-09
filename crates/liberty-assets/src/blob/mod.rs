//! The blob store port ([`BlobStore`]: bytes by content key) and its
//! `object_store` adapter (M4 Task A4).

mod config;
mod error;
mod hashing;
mod key;
mod object_store;
mod staging;
mod store;

pub use config::BlobConfig;
pub use error::{BackendKind, BlobConfigError, BlobError};
pub use hashing::{ContentDigests, ContentHasher, TooLarge, WireHasher};
pub use key::{BlobKey, BlobPrefix};
pub use object_store::ObjectStoreBlobs;
pub use staging::{PromoteError, StagedBlob};
pub use store::{
    BlobBody, BlobDeleter, BlobStore, ByteRange, DerivedCursor, DerivedSources, StaleStaging,
    Stored,
};
