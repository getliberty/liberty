//! [`Cutoff`]: the one [`Deadline`] of an evaluation, for every caller
//! (a query endpoint, a listener filter, a webhook rule): a point in time,
//! optionally also cancelled when the waiting request goes away
//! ([`Cutoff::cancellable`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::context::Deadline;

/// Expired once `at` has passed, or once it was cancelled.
#[derive(Debug)]
pub struct Cutoff {
    at: Instant,
    cancelled: Option<Arc<AtomicBool>>,
}

/// Cancels its [`Cutoff`] when dropped: a request holds it while it waits
/// for the evaluation.
#[derive(Debug)]
pub struct CancelOnDrop(Arc<AtomicBool>);

impl Cutoff {
    /// Expires at `at`.
    pub fn at(at: Instant) -> Self {
        Self {
            at,
            cancelled: None,
        }
    }

    /// Expires at `at`, or as soon as the returned guard is dropped.
    pub fn cancellable(at: Instant) -> (Self, CancelOnDrop) {
        let flag = Arc::new(AtomicBool::new(false));
        let cutoff = Self {
            at,
            cancelled: Some(Arc::clone(&flag)),
        };
        (cutoff, CancelOnDrop(flag))
    }
}

impl Deadline for Cutoff {
    fn expired(&self) -> bool {
        self.cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
            || Instant::now() >= self.at
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::Cutoff;
    use crate::eval::Deadline;

    #[test]
    fn a_cutoff_expires_at_its_instant_or_when_its_guard_drops() {
        let later = Instant::now() + Duration::from_secs(3_600);
        assert!(!Cutoff::at(later).expired());
        assert!(Cutoff::at(Instant::now()).expired());
        let (cutoff, guard) = Cutoff::cancellable(later);
        assert!(!cutoff.expired());
        drop(guard);
        assert!(cutoff.expired());
    }
}
