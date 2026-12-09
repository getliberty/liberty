//! [`ContentHasher`]: one streaming pass feeding SHA-1 (wire ids) and
//! SHA-256 (storage keys), counting bytes against a cap. [`WireHasher`]
//! checks export identities without computing a storage key.
//!
//! Cost: O(n) in the bytes hashed, O(1) memory. Each chunk is fed to both
//! hashers in [`STRIDE`]-byte slices, so the second hasher reads bytes the
//! first one just pulled into L1 instead of streaming the chunk from memory
//! twice. Both hashers use the CPU's SHA instructions where present
//! (`RustCrypto`, `cpufeatures`).

use liberty_core::{Sha1Hex, Sha256Hex};
use sha1::Digest as _;

/// Bytes fed to one hasher before the other: small enough to stay in L1.
const STRIDE: usize = 16 * 1024;

/// SHA-1, SHA-256 and the byte count of one body, in one pass.
#[derive(Debug, Clone)]
pub struct ContentHasher {
    wire: WireHasher,
    sha256: sha2::Sha256,
}

/// Capped SHA-1 for checking wire asset identities. Use [`ContentHasher`]
/// when writing a blob, which also requires its SHA-256 storage key.
#[derive(Debug, Clone)]
pub struct WireHasher {
    sha1: sha1::Sha1,
    size: u64,
    limit: u64,
    over: bool,
}

/// What [`ContentHasher`] computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentDigests {
    /// The wire id (`sha1hash`, `assetId`).
    pub sha1: Sha1Hex,
    /// The storage key (`blobs/<sha256>`).
    pub sha256: Sha256Hex,
    /// The byte count.
    pub size: u64,
}

/// The body passed its cap of `limit` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the body is larger than {limit} bytes")]
pub struct TooLarge {
    /// The cap it passed, in bytes.
    pub limit: u64,
}

impl WireHasher {
    /// A hasher that accepts at most `limit` bytes.
    pub fn new(limit: u64) -> Self {
        Self {
            sha1: sha1::Sha1::new(),
            size: 0,
            limit,
            over: false,
        }
    }

    /// Hashes `chunk`, or refuses it whole when it would take the count past
    /// the cap. Once refused, every later chunk is refused too.
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), TooLarge> {
        self.update_with(chunk, |_| {})
    }

    fn update_with(&mut self, chunk: &[u8], mut also: impl FnMut(&[u8])) -> Result<(), TooLarge> {
        // `usize` is at most 64 bits on every target we build for.
        let size = self.size.saturating_add(chunk.len() as u64);
        if self.over || size > self.limit {
            self.over = true;
            return Err(TooLarge { limit: self.limit });
        }
        for slice in chunk.chunks(STRIDE) {
            self.sha1.update(slice);
            also(slice);
        }
        self.size = size;
        Ok(())
    }

    /// The wire digest of everything accepted.
    pub fn finish(self) -> Sha1Hex {
        Sha1Hex::from_bytes(self.sha1.finalize().into())
    }
}

impl ContentHasher {
    /// A hasher that accepts at most `limit` bytes.
    pub fn new(limit: u64) -> Self {
        Self {
            wire: WireHasher::new(limit),
            sha256: sha2::Sha256::new(),
        }
    }

    /// Updates both digests under the same cap as [`WireHasher::update`].
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), TooLarge> {
        self.wire
            .update_with(chunk, |slice| self.sha256.update(slice))
    }

    /// The digests of everything accepted.
    pub fn finish(self) -> ContentDigests {
        ContentDigests {
            size: self.wire.size,
            sha1: self.wire.finish(),
            sha256: Sha256Hex::from_bytes(self.sha256.finalize().into()),
        }
    }
}
