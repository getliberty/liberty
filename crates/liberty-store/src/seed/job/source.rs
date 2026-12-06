//! Where an import stands in its input: [`SourcePosition`] (bytes read and
//! the SHA-256 of exactly those bytes) and [`ResumableSource`], the
//! document stream that reports it. A job's checkpoint is the position
//! after its last committed chunk; a resume re-reads the input to that
//! offset and must reproduce the hash (`seed::job::run`).
//!
//! Complexity: hashing is `O(bytes read)`, once; a position is `O(1)`
//! (one SHA-256 finalisation of a copy of the running state).

use std::fmt;

use liberty_core::Sha256Hex;
use sha2::{Digest as _, Sha256};

/// Bytes of the input read so far (`import_jobs.source_offset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SourceOffset(u64);

impl SourceOffset {
    /// The offset `bytes` from the input's start.
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The offset in bytes.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SourceOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.0)
    }
}

/// A point in an import's input: bytes read, and their hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourcePosition {
    /// Bytes read from the input's start.
    pub offset: SourceOffset,
    /// The SHA-256 of those bytes.
    pub prefix_sha256: Sha256Hex,
}

impl SourcePosition {
    /// Where every input starts: no bytes, the hash of no bytes.
    pub fn start() -> Self {
        PrefixHasher::default().position()
    }
}

/// A document stream that knows its position in its input, so an import
/// job can checkpoint it and a resume can find (and verify) where the job
/// stopped. After `n` documents, the position is just past the bytes of
/// document `n` (`read_ndjson` implements it).
pub trait ResumableSource {
    /// Bytes read so far (cheap: no hashing).
    fn offset(&self) -> SourceOffset;
    /// Bytes read so far and their hash.
    fn position(&self) -> SourcePosition;
}

/// A running [`SourcePosition`]: feed it every input byte in order.
#[derive(Debug, Clone, Default)]
pub(crate) struct PrefixHasher {
    offset: u64,
    sha: Sha256,
}

impl PrefixHasher {
    /// Adds `bytes`, the next bytes of the input. `O(bytes)`.
    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.offset += bytes.len() as u64;
        self.sha.update(bytes);
    }

    pub(crate) fn offset(&self) -> SourceOffset {
        SourceOffset(self.offset)
    }

    /// The position after every byte so far. `O(1)`.
    pub(crate) fn position(&self) -> SourcePosition {
        SourcePosition {
            offset: SourceOffset(self.offset),
            prefix_sha256: Sha256Hex::from_bytes(self.sha.clone().finalize().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PrefixHasher, SourceOffset, SourcePosition};

    #[test]
    fn the_position_hashes_exactly_the_bytes_fed() {
        let mut hasher = PrefixHasher::default();
        assert_eq!(hasher.position(), SourcePosition::start());
        assert_eq!(
            SourcePosition::start().prefix_sha256.to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        hasher.update(b"ab");
        hasher.update(b"c");
        let position = hasher.position();
        assert_eq!(position.offset, SourceOffset::new(3));
        assert_eq!(
            position.prefix_sha256.to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
