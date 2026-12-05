//! [`SchemaRevision`]: the identity of one deployed specification text.

use sha2::{Digest, Sha256};

/// Identifies one deployed specification text: the first 8 bytes of the
/// SHA-256 of the text as sent. The same text is the same revision on
/// every node, so caches keyed by it need no invalidation.
///
/// A revision only tells versions of one API apart; it is not an identity
/// across APIs. Two tenants may deploy the same text, and 64 bits are not
/// collision-resistant against a tenant that crafts one. A cache shared
/// across APIs (a compiled-operation cache) keys on the API identity
/// (project, dataset, tag) and the revision, never on the revision alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SchemaRevision(u64);

impl SchemaRevision {
    pub(super) fn of(text: &str) -> Self {
        let digest = Sha256::digest(text.as_bytes());
        let mut first = [0_u8; 8];
        first.copy_from_slice(&digest[..8]);
        Self(u64::from_be_bytes(first))
    }

    /// The revision as a number.
    pub const fn get(self) -> u64 {
        self.0
    }
}
