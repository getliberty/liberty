//! Prefetch id set and exclusive family-lock set for a [`VariantBatch`].
//!
//! Derives every touched document id directly from
//! [`liberty_mutate::VariantAction::for_each_id`] so read-set prefetching,
//! family locking, and execution share one single source of truth.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::write::{CommitError, VariantBatch};

/// Sorted, deduplicated document ids to prefetch and family base ids to lock
/// exclusively for a [`VariantBatch`].
pub(crate) struct VariantReadSet {
    /// Every document id any action in the batch may read or write.
    pub(crate) reads: Arc<[String]>,
    /// Base id of every document family touched by the batch (`commit_txn`
    /// locks these exclusively so concurrent variant writes serialize cleanly).
    pub(crate) families: Arc<[String]>,
}

/// Derives the prefetch and family-lock sets for `batch`.
///
/// Cost: O(actions × log(ids)).
pub(crate) fn variant_read_set(batch: &VariantBatch) -> Result<VariantReadSet, CommitError> {
    let mut reads = BTreeSet::new();
    let mut families = BTreeSet::new();
    for (index, action) in batch.actions().iter().enumerate() {
        action
            .for_each_id(|id| {
                reads.insert(id.to_string());
                families.insert(id.base().to_owned());
            })
            .map_err(|kind| CommitError::Variant {
                index,
                kind: Box::new(kind),
            })?;
    }
    Ok(VariantReadSet {
        reads: reads.into_iter().collect(),
        families: families.into_iter().collect(),
    })
}
