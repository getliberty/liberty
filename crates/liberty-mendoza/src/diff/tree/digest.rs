//! Content digests of JSON values (SHA-256, as in the Go reference).
//!
//! Equal digests are taken to mean equal values, so the digest must be
//! collision resistant: a user who can craft colliding documents could make
//! the differ emit a wrong patch. One hardening over the Go hasher: object
//! keys are length-prefixed (Go concatenates them unframed). Numbers are
//! hashed by their double value, as `JSON.parse` reads them (`1` and `1.0`
//! are the same number; `-0` hashes as `0`, which it is written as).
//!
//! A subtree both documents share (the same storage, `Value::ptr_eq`) is
//! not hashed at all: it gets a [`Digest::shared`] naming the pair, which
//! equals only the digest of its partner (`super::shared`).

use std::hash::{Hash, Hasher};

use sha2::{Digest as _, Sha256};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Digest([u8; 32]);

/// The last 24 bytes of every [`Digest::shared`]. A SHA-256 digest ending
/// in them would take about 2^192 tries to find, so a shared digest never
/// equals a content digest.
const SHARED_MARK: [u8; 24] = *b"liberty:mendoza:shared\0\0";

const TAG_STRING: u8 = 0;
const TAG_NUMBER: u8 = 1;
const TAG_OBJECT: u8 = 2;
const TAG_ARRAY: u8 = 3;
const TAG_TRUE: u8 = 4;
const TAG_FALSE: u8 = 5;
const TAG_NULL: u8 = 6;

impl Digest {
    pub(super) fn null() -> Self {
        Self::tagged(TAG_NULL, &[])
    }

    pub(super) fn bool(value: bool) -> Self {
        Self::tagged(if value { TAG_TRUE } else { TAG_FALSE }, &[])
    }

    pub(super) fn string(value: &str) -> Self {
        Self::tagged(TAG_STRING, value.as_bytes())
    }

    pub(super) fn number(value: f64) -> Self {
        // `-0.0 + 0.0` is `0.0`: both zeros hash alike.
        Self::tagged(TAG_NUMBER, &(value + 0.0).to_bits().to_be_bytes())
    }

    /// The digest of shared pair `pair`: equal for both partners, unequal to
    /// every other shared or content digest. The pair number is spread over
    /// the first 8 bytes (a bijection), which index tables hash by.
    pub(super) fn shared(pair: u64) -> Self {
        let mut bytes = [0_u8; 32];
        let spread = pair.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        bytes[..8].copy_from_slice(&spread.to_le_bytes());
        bytes[8..].copy_from_slice(&SHARED_MARK);
        Self(bytes)
    }

    fn tagged(tag: u8, payload: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update([tag]);
        hasher.update(payload);
        Self(hasher.finalize().into())
    }

    pub(crate) fn xor(self, other: Self) -> Self {
        let mut out = self.0;
        for (byte, other) in out.iter_mut().zip(other.0) {
            *byte ^= other;
        }
        Self(out)
    }

    pub(super) fn is_zero(&self) -> bool {
        self.0 == [0; 32]
    }
}

/// Builds the digest of an object from its fields, in sorted key order.
pub(super) struct ObjectHasher(Sha256);

impl ObjectHasher {
    pub(super) fn new() -> Self {
        let mut hasher = Sha256::new();
        hasher.update([TAG_OBJECT]);
        Self(hasher)
    }

    pub(super) fn field(&mut self, key: &str, value: Digest) {
        self.0.update((key.len() as u64).to_be_bytes());
        self.0.update(key.as_bytes());
        self.0.update(value.0);
    }

    pub(super) fn finish(self) -> Digest {
        Digest(self.0.finalize().into())
    }
}

/// Builds the digest of an array from its elements, in order.
pub(super) struct ArrayHasher(Sha256);

impl ArrayHasher {
    pub(super) fn new() -> Self {
        let mut hasher = Sha256::new();
        hasher.update([TAG_ARRAY]);
        Self(hasher)
    }

    pub(super) fn element(&mut self, value: Digest) {
        self.0.update(value.0);
    }

    pub(super) fn finish(self) -> Digest {
        Digest(self.0.finalize().into())
    }
}

impl Hash for Digest {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut prefix = [0u8; 8];
        prefix.copy_from_slice(&self.0[..8]);
        state.write_u64(u64::from_le_bytes(prefix));
    }
}

/// Hasher for tables keyed by digests. Digests are already uniformly
/// distributed, so their first eight bytes are used instead of `SipHash`.
#[derive(Default)]
pub(super) struct PrefixHasher(u64);

impl Hasher for PrefixHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(byte);
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 ^= value;
    }
}
