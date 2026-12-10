//! Load shedding: beyond `compute_queue` waiting transforms a request is
//! refused (`AssetError::Busy`, 503) instead of queueing without bound.
//!
//! One counting semaphore of `compute_permits + compute_queue` slots: a job
//! holds a slot from admission until its work has finished (running or
//! waiting), so at most `compute_queue` jobs ever wait. Admission is one
//! atomic compare-and-swap, O(1), and never waits.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use std::num::NonZeroUsize;

use liberty_core::AssetLimits;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

use crate::error::AssetError;

/// Jobs the compute pool admits at once, running and waiting:
/// `compute_permits + compute_queue` on a machine with `cores` cores. The
/// one computation of it (the transform cache bounds its pending L2 writes
/// by it too).
pub(crate) fn admission_slots(limits: &AssetLimits, cores: NonZeroUsize) -> NonZeroUsize {
    limits
        .compute_permits
        .resolve(cores)
        .saturating_add(limits.compute_queue.resolve(cores).get())
}

/// The admission gate.
#[derive(Debug)]
pub(super) struct Admission {
    slots: Arc<Semaphore>,
    /// The slots `slots` started with.
    capacity: usize,
    total_admitted: AtomicU64,
    shed: AtomicU64,
}

impl Admission {
    /// A gate of `slots` jobs, running and waiting together.
    pub(super) fn new(slots: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(slots)),
            capacity: slots,
            total_admitted: AtomicU64::new(0),
            shed: AtomicU64::new(0),
        }
    }

    /// A slot, or [`AssetError::Busy`] when every slot is taken (counted as
    /// shed) or the gate is closed (shutdown, not counted).
    /// Dropping the slot frees it.
    pub(super) fn admit(&self) -> Result<OwnedSemaphorePermit, AssetError> {
        match Arc::clone(&self.slots).try_acquire_owned() {
            Ok(slot) => {
                self.total_admitted.fetch_add(1, Ordering::Relaxed);
                Ok(slot)
            }
            Err(TryAcquireError::NoPermits) => {
                self.shed.fetch_add(1, Ordering::Relaxed);
                Err(AssetError::Busy)
            }
            Err(TryAcquireError::Closed) => Err(AssetError::Busy),
        }
    }

    /// Refuses every later admission (graceful shutdown).
    pub(super) fn close(&self) {
        self.slots.close();
    }

    /// Slots in all (running plus queued jobs).
    pub(super) const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Slots taken now (jobs running or waiting).
    pub(super) fn admitted(&self) -> usize {
        self.capacity - self.slots.available_permits()
    }

    /// Jobs admitted so far (cumulative).
    pub(super) fn total_admitted(&self) -> u64 {
        self.total_admitted.load(Ordering::Relaxed)
    }

    /// Jobs refused so far.
    pub(super) fn shed(&self) -> u64 {
        self.shed.load(Ordering::Relaxed)
    }
}
