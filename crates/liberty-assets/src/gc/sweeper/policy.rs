//! [`GcPolicy`]: everything a sweeper reads, built once from checked limits
//! (their one home); and [`StoreHealth`]: when to stop a sweep because the
//! blob store is down.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_core::{CheckedLimits, GcBatch, GcGrace, StagingMaxAge};

use crate::blob::{BackendKind, BlobError};
use crate::catalog::GcObjectsError;

/// What a sweeper reads: one typed policy, built once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcPolicy {
    /// Time between two sweeps of one node (the server's periodic worker).
    pub period: Duration,
    /// Unreferenced claims younger than this are kept.
    pub grace: GcGrace,
    /// How long one blob's object delete may take.
    pub delete_deadline: Duration,
    /// Staging uploads older than this are deleted.
    pub staging_max_age: StagingMaxAge,
    /// How much one sweep may do.
    pub batch: GcBatch,
    /// Deletes in a row that find the store down before a sweep stops
    /// ([`super::super::GcStopped::BlobStoreUnavailable`]).
    pub store_down_after: NonZeroU32,
}

impl GcPolicy {
    /// The policy of `limits.assets`; checked limits
    /// ([`Limits::check`](liberty_core::Limits::check)) keep the staging
    /// age above the longest upload
    /// ([`Limits::check_staging_age`](liberty_core::Limits::check_staging_age)),
    /// so no sweep deletes an upload still in flight.
    pub fn from_limits(limits: &CheckedLimits) -> Self {
        let assets = &limits.assets;
        Self {
            period: assets.gc_period,
            grace: assets.gc_grace,
            delete_deadline: assets.gc_delete_deadline,
            staging_max_age: assets.staging_max_age,
            batch: assets.gc_batch,
            store_down_after: assets.gc_store_down_after,
        }
    }

    /// The batch as a listing limit (a `u32` always fits a `usize` on the
    /// 32- and 64-bit targets we build).
    pub(in crate::gc) fn batch_len(self) -> usize {
        self.batch.get() as usize
    }
}

/// Counts consecutive deletes that failed because the store is down.
#[derive(Debug)]
pub(in crate::gc) struct StoreHealth {
    streak: u32,
    down_after: NonZeroU32,
}

impl StoreHealth {
    /// No failures yet; down after `policy.store_down_after` in a row.
    pub(in crate::gc) fn new(policy: GcPolicy) -> Self {
        Self {
            streak: 0,
            down_after: policy.store_down_after,
        }
    }

    /// Records an object delete's outcome; `Some(streak)` once the store
    /// counts as down.
    pub(in crate::gc) fn objects(
        &mut self,
        outcome: Option<&GcObjectsError<BlobError>>,
    ) -> Option<u32> {
        let down = match outcome {
            None => false,
            Some(GcObjectsError::TimedOut) => true,
            Some(GcObjectsError::Failed(error)) => unavailable(error),
        };
        self.observe(down)
    }

    /// Records a single store request's outcome (a staging delete, an
    /// orphan check or delete), as [`Self::objects`].
    pub(in crate::gc) fn request(&mut self, outcome: Option<&BlobError>) -> Option<u32> {
        self.observe(outcome.is_some_and(unavailable))
    }

    fn observe(&mut self, down: bool) -> Option<u32> {
        self.streak = if down { self.streak + 1 } else { 0 };
        (self.streak >= self.down_after.get()).then_some(self.streak)
    }
}

fn unavailable(error: &BlobError) -> bool {
    matches!(
        error,
        BlobError::Backend {
            kind: BackendKind::Unavailable,
            ..
        }
    )
}
