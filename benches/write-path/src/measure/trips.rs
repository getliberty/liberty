//! Client→server round trips by kind: deterministic per transaction, so
//! they compare the write paths on a busy machine too.

use std::sync::atomic::{AtomicU64, Ordering};

/// Client→server round trips by kind (deterministic per transaction).
#[derive(Debug, Default)]
pub(crate) struct RoundTrips {
    /// The read step (txn lookup + documents).
    pub(crate) read: AtomicU64,
    /// `commit_txn` / `commit_batch` calls.
    pub(crate) commit: AtomicU64,
    /// C2 `txn_index` lookups after an error.
    pub(crate) lookup: AtomicU64,
    /// Sequencer cycles that ran (`sequence`, `sequence_led`).
    pub(crate) sequence: AtomicU64,
    /// `sequence_led` calls that deferred to another node's lease.
    pub(crate) deferred: AtomicU64,
    /// Separate `NOTIFY` statements.
    pub(crate) notify: AtomicU64,
    /// Tailer reads of `txn_seq`.
    pub(crate) tail: AtomicU64,
    /// Answers whose requester was gone (A: its node was killed).
    pub(crate) orphaned: AtomicU64,
}

impl RoundTrips {
    /// Adds one to `counter`.
    pub(crate) fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}
