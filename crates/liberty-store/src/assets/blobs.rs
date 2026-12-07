//! The `asset_blobs` and `asset_claims` tables: the handle the catalog's
//! operations hang on ([`AssetBlobs`]), the row types, and the per-blob
//! advisory lock.
//!
//! # Lock protocol (human review)
//!
//! Every write of one blob's rows runs in a transaction that first takes
//! its advisory lock ([`blob_lock_key`], [`lock_blob`]): a claim
//! ([`AssetBlobs::claim`]), [`AssetBlobs::mark_stored`], and each locked
//! phase of a collection ([`AssetBlobs::gc_release`],
//! [`AssetBlobs::gc_resume`]). They run one after the other; the lock is
//! released at commit or rollback. Two digests whose keys collide share a
//! lock: that only serialises them, it never lets two operations on one
//! blob overlap.
//!
//! The states of one blob, every transition under the lock:
//!
//! ```text
//!   (no row) --claim--> unstored --mark_stored--> stored
//!   unstored | stored --gc_release of the last claim--> deleting
//!   unstored | stored --dataset purge of the last claim--> deleting (abandoned: to_timestamp(0))
//!   deleting --objects deleted, then the row--> (no row)
//!   deleting --claim once the mark is abandoned (2 x deadline)--> unstored
//!   deleting --gc_resume once the mark is abandoned--> deleting (re-marked)
//! ```
//!
//! An upload runs claim → put → `mark_stored` → document commit. A claim of
//! an unstored row answers `New` (an earlier put may have crashed), of a
//! deleting row `Deleting` (its objects are being deleted: storing them now
//! could lose them). Object deletes run outside any transaction, so no lock
//! is held across object-store calls.
//!
//! One write runs without the lock: [`AssetBlobs::gc_candidates`] renews
//! the claims it found referenced. Renewing only moves a claim time
//! forward, which can delay a release but never allow one, and the release
//! re-checks everything under the lock (`gc.rs`).

use std::time::Duration;

use liberty_core::{Sha1Hex, Sha256Hex};
use serde_json::value::RawValue;
use sqlx::PgConnection;
use sqlx::postgres::types::PgInterval;
use sqlx::types::Json;
use time::OffsetDateTime;

use crate::catalog::Catalog;
use crate::error::StoreError;
use crate::locks::{self, LockClass, LockMode};

/// The two keys of a blob's advisory lock,
/// `pg_advisory_xact_lock(class, key)` ([`blob_lock_key`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobLockKey {
    /// The asset lock class, the same for every blob.
    pub class: i32,
    /// The first four bytes of the SHA-256 (big-endian): uniformly
    /// distributed, so collisions only serialise unrelated blobs, rarely.
    pub key: i32,
}

/// The advisory lock blob `sha256`'s operations take: for operators
/// reading `pg_locks`, and for tests that hold it.
pub fn blob_lock_key(sha256: &Sha256Hex) -> BlobLockKey {
    let [a, b, c, d, ..] = *sha256.as_bytes();
    BlobLockKey {
        class: LockClass::AssetBlob.id(),
        key: i32::from_be_bytes([a, b, c, d]),
    }
}

/// Blob rows, claims, lookups and garbage-collection queries
/// ([`Catalog::asset_blobs`]).
#[derive(Debug, Clone, Copy)]
pub struct AssetBlobs<'c> {
    pub(super) catalog: &'c Catalog,
}

impl Catalog {
    /// The asset catalog: blobs stored once, claimed per project.
    pub fn asset_blobs(&self) -> AssetBlobs<'_> {
        AssetBlobs { catalog: self }
    }
}

/// A blob an upload has hashed and is about to store.
#[derive(Debug, Clone, Copy)]
pub struct NewBlob<'a> {
    /// The SHA-256 of its bytes (storage key).
    pub sha256: Sha256Hex,
    /// The SHA-1 of its bytes (wire id).
    pub sha1: Sha1Hex,
    /// Its size in bytes.
    pub size: u64,
    /// Image header facts (JSON), stored by the first claim only; `None`
    /// for files.
    pub probe: Option<&'a RawValue>,
}

/// A stored blob as one project sees it.
#[derive(Debug, Clone)]
pub struct StoredBlob {
    /// The SHA-256 of its bytes.
    pub sha256: Sha256Hex,
    /// The SHA-1 of its bytes.
    pub sha1: Sha1Hex,
    /// Its size in bytes.
    pub size: u64,
    /// Image header facts as first claimed (JSON text as written).
    pub probe: Option<Box<RawValue>>,
    /// The project's last claim (or the last GC scan that found it
    /// referenced in the project).
    pub last_claimed: OffsetDateTime,
}

/// Takes the advisory lock of blob `sha256` until `tx` ends. Blocks while
/// another transaction holds it.
pub(super) async fn lock_blob(tx: &mut PgConnection, sha256: &Sha256Hex) -> Result<(), StoreError> {
    let key = blob_lock_key(sha256);
    locks::take(tx, LockClass::AssetBlob, key.key, LockMode::Exclusive).await?;
    Ok(())
}

/// `size` as the `bigint` column stores it.
pub(super) fn size_column(size: u64) -> Result<i64, StoreError> {
    i64::try_from(size).map_err(|error| StoreError::InvalidStoredValue {
        column: "asset_blobs.size",
        value: size.to_string(),
        reason: error.to_string(),
    })
}

/// A stored row's typed values; a value outside its column's CHECK is an
/// error, never truncated.
pub(super) struct BlobColumns {
    pub(super) sha256: Vec<u8>,
    pub(super) sha1: Vec<u8>,
    pub(super) size: i64,
    pub(super) probe: Option<Json<Box<RawValue>>>,
    pub(super) last_claimed: OffsetDateTime,
}

impl TryFrom<BlobColumns> for StoredBlob {
    type Error = StoreError;

    fn try_from(row: BlobColumns) -> Result<Self, StoreError> {
        Ok(Self {
            sha256: sha256_column(row.sha256)?,
            sha1: Sha1Hex::from_bytes(digest("asset_blobs.sha1", row.sha1)?),
            size: u64::try_from(row.size).map_err(|error| StoreError::InvalidStoredValue {
                column: "asset_blobs.size",
                value: row.size.to_string(),
                reason: error.to_string(),
            })?,
            probe: row.probe.map(|Json(probe)| probe),
            last_claimed: row.last_claimed,
        })
    }
}

/// `duration` as a PostgreSQL `interval` (microsecond precision; a finer
/// or larger duration is an encode error, never rounded).
pub(crate) fn interval(duration: Duration) -> Result<PgInterval, StoreError> {
    PgInterval::try_from(duration).map_err(|error| StoreError::Database(sqlx::Error::Encode(error)))
}

/// An `asset_blobs.sha256` value as its digest.
pub(crate) fn sha256_column(bytes: Vec<u8>) -> Result<Sha256Hex, StoreError> {
    digest("asset_blobs.sha256", bytes).map(Sha256Hex::from_bytes)
}

/// A `bytea` digest column as its fixed-size array.
fn digest<const N: usize>(column: &'static str, bytes: Vec<u8>) -> Result<[u8; N], StoreError> {
    <[u8; N]>::try_from(bytes).map_err(|bytes| StoreError::InvalidStoredValue {
        column,
        value: format!("{} bytes", bytes.len()),
        reason: format!("a digest is {N} bytes"),
    })
}
