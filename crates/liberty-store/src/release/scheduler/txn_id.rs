//! The transaction ids the scheduler derives, so a retry after a crash
//! finds its own earlier commit.

use liberty_core::{KeyColumnBounds, ReleaseId, Rev, TransactionId};

use crate::error::StoreError;

/// Derives a deterministic, idempotent [`TransactionId`] from
/// `(prefix, release_id, release_rev)` so retrying a scheduled publish
/// (`"sched"`) or terminal error patch (`"sched-err"`) after a crash hits
/// `TransactionExists` instead of re-applying or falsely detecting drift.
///
/// When the literal `<prefix>:<release>:<rev>` exceeds
/// [`KeyColumnBounds::MAX_TRANSACTION_ID_BYTES`], falls back to a 128-bit
/// two-seed FNV-1a digest (collision-resistant for bounded internal
/// idempotency keys without introducing a new store dependency).
pub(super) fn derived_txn_id(
    prefix: &str,
    release: &ReleaseId,
    rev: &Rev,
) -> Result<TransactionId, StoreError> {
    let candidate = format!("{prefix}:{release}:{rev}");
    let text = if candidate.len() <= KeyColumnBounds::MAX_TRANSACTION_ID_BYTES {
        candidate
    } else {
        let (h1, h2) = fnv1a_128(release.as_str(), rev.as_str());
        format!("{prefix}:{h1:016x}{h2:016x}")
    };
    text.parse().map_err(|error| {
        tracing::error!(%error, "derived scheduler transaction id failed validation");
        StoreError::Invariant("derived scheduler transaction id failed validation")
    })
}

fn fnv1a_128(a: &str, b: &str) -> (u64, u64) {
    const OFFSET_1: u64 = 0xcbf2_9ce4_8422_2325;
    const OFFSET_2: u64 = 0x8422_2325_cbf2_9ce4;
    const PRIME: u64 = 0x0100_0000_01b3;
    let hash = |mut h: u64, sep: u8| {
        for byte in a.as_bytes().iter().chain(&[sep]).chain(b.as_bytes()) {
            h ^= u64::from(*byte);
            h = h.wrapping_mul(PRIME);
        }
        h
    };
    (hash(OFFSET_1, 0), hash(OFFSET_2, 0xff))
}
