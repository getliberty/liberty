//! Staging uploads under `blobs/.staging/<uuid>`, hashed while they stream
//! and copied to their final key (`blobs/<sha256>`) once the digest is
//! known: [`StagedBlob`].
//!
//! The body passes through one [`ContentHasher`] on its way into
//! [`BlobStore::put_stream`], so the bytes are read once and memory stays
//! bounded by the store's part buffer. A body over the cap stops the write
//! the moment the count passes it; nothing is left under the staging key.

use std::fmt;

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::BoxStream;
use uuid::Uuid;

use super::{BlobError, BlobKey, BlobStore, ContentDigests, ContentHasher, Stored};

/// The id of one staged upload: a `UUIDv7`, so the staging keys of one
/// instance sort by start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct StagingId(Uuid);

impl StagingId {
    /// A new id: the current time and random bits.
    pub(super) fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// The id in a listed staging key (32 lowercase hex digits).
    pub(super) fn parse(text: &str) -> Option<Self> {
        // One spelling per id: only the form `Display` writes.
        let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if text.len() != 32 || !text.bytes().all(lower_hex) {
            return None;
        }
        let mut bytes = [0_u8; 16];
        hex::decode_to_slice(text, &mut bytes).ok()?;
        Some(Self(Uuid::from_bytes(bytes)))
    }
}

impl fmt::Display for StagingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.as_simple().fmt(f)
    }
}

/// An upload written under its staging key and hashed, not yet under its
/// content key. Dropping it leaves the staging object for the GC
/// (`staging_older_than`): promote or discard it.
#[derive(Debug)]
#[must_use = "a staged upload must be promoted or discarded"]
pub struct StagedBlob {
    key: BlobKey,
    digests: ContentDigests,
    stored: Stored,
}

impl StagedBlob {
    /// Streams `body` to a new staging key, hashing it on the way, and
    /// refusing it with [`BlobError::TooLarge`] past `limit` bytes.
    pub async fn write<B: BlobStore>(
        store: &B,
        body: BoxStream<'_, Result<Bytes, BlobError>>,
        limit: u64,
    ) -> Result<Self, BlobError> {
        let key = BlobKey::staging(&StagingId::new());
        let mut hasher = ContentHasher::new(limit);
        let hashed = body.map(|chunk| {
            let chunk = chunk?;
            hasher
                .update(&chunk)
                .map_err(|too_large| BlobError::TooLarge {
                    limit: too_large.limit,
                })?;
            Ok(chunk)
        });
        let stored = store.put_stream(&key, hashed.boxed()).await?;
        Ok(Self {
            key,
            digests: hasher.finish(),
            stored,
        })
    }

    /// The upload's digests and size.
    pub fn digests(&self) -> &ContentDigests {
        &self.digests
    }

    /// Its staging key.
    pub fn key(&self) -> &BlobKey {
        &self.key
    }

    /// How the store wrote it.
    pub fn stored(&self) -> Stored {
        self.stored
    }

    /// Copies the upload to `blobs/<sha256>` and deletes the staging key;
    /// returns the content key. Idempotent: the content key may already
    /// hold the same bytes. Once the copy succeeded the blob is stored: a
    /// failed delete of the staging key is logged and left to the GC
    /// (`staging_older_than`). A failed copy hands the upload back
    /// ([`PromoteError`]) so the caller can discard it.
    pub async fn promote<B: BlobStore>(self, store: &B) -> Result<BlobKey, PromoteError> {
        let target = BlobKey::blob(&self.digests.sha256);
        if let Err(error) = store.copy(&self.key, &target).await {
            return Err(PromoteError {
                staged: Box::new(self),
                error,
            });
        }
        if let Err(error) = store.delete(&self.key).await {
            tracing::warn!(key = self.key.as_str(), %error, "staged upload not deleted; GC will");
        }
        Ok(target)
    }

    /// Deletes the staging key (the blob was a duplicate, or refused).
    pub async fn discard<B: BlobStore>(self, store: &B) -> Result<(), BlobError> {
        store.delete(&self.key).await
    }
}

/// A promotion whose copy failed: nothing is under the content key, and
/// the staged upload is handed back to be discarded.
#[derive(Debug, thiserror::Error)]
#[error("copying the staged upload {} to its content key: {error}", .staged.key.as_str())]
pub struct PromoteError {
    /// The upload, still under its staging key.
    pub staged: Box<StagedBlob>,
    /// Why the copy failed.
    #[source]
    pub error: BlobError,
}
