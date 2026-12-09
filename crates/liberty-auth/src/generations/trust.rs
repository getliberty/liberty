//! How long a node trusts the values it follows ([`Trust`]): until two
//! revalidation periods plus the pass budget after the start of the last
//! pass that succeeded, and not at all after a failed one; and why a pass
//! failed ([`RevalidationError`]). A node whose passes stop (a statement
//! that never answers, a worker that died) therefore stops serving cached
//! credentials within that window instead of serving them until it is
//! restarted (decision 2026-12-18-revocation-gaps). [`Trust`] is public:
//! every per-node cache revalidated by a server worker uses it to fail
//! closed when the passes stop (the API's CORS origin cache too).
//! Human review: auth (revocation latency).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use liberty_store::StoreError;
use tokio::time::Instant;
use tokio::time::error::Elapsed;

/// Why [`AccessGenerations::revalidate`](super::AccessGenerations::revalidate)
/// failed. Either way no cached credential is served until a pass succeeds,
/// and every listener checks its access again.
#[derive(Debug, thiserror::Error)]
pub enum RevalidationError {
    /// The followed generations or sessions could not be read.
    #[error("cannot read the followed access generations or sessions")]
    Store(#[from] StoreError),
    /// The pass took longer than `AuthLimits::access_pass_budget`.
    #[error("the access revalidation pass took longer than its {budget:?} budget")]
    TimedOut {
        /// The budget it outlived.
        budget: Duration,
        /// The timer's answer.
        #[source]
        source: Elapsed,
    },
}

/// The window during which the followed values are trusted. O(1) to check:
/// one clock read and one atomic load.
#[derive(Debug)]
pub struct Trust {
    epoch: Instant,
    /// Nanoseconds after `epoch` until which the values are trusted (0, a
    /// time already past, after a failed pass).
    until: AtomicU64,
    window: Duration,
}

impl Trust {
    /// Trust for `window` from now: the values each read when first
    /// followed count as one pass.
    pub fn new(window: Duration) -> Self {
        Self {
            epoch: Instant::now(),
            until: AtomicU64::new(nanos(window)),
            window,
        }
    }

    /// Now, as [`Self::renew`] takes the start of a pass.
    pub fn now(&self) -> u64 {
        nanos(self.epoch.elapsed())
    }

    /// Whether the values may be served now.
    pub fn holds(&self) -> bool {
        self.holds_at(self.now())
    }

    /// Whether the values may be served at `now` ([`Self::now`]): strictly
    /// before the end of the window.
    pub fn holds_at(&self, now: u64) -> bool {
        now < self.until.load(Ordering::Acquire)
    }

    /// A pass that started at `started` ([`Self::now`]) succeeded.
    pub fn renew(&self, started: u64) {
        let until = started.saturating_add(nanos(self.window));
        self.until.store(until, Ordering::Release);
    }

    /// A pass failed: nothing is trusted until one succeeds.
    pub fn lapse(&self) {
        self.until.store(0, Ordering::Release);
    }
}

/// `span` in nanoseconds; a span past `u64::MAX` (584 years) saturates,
/// which is forever for a node.
fn nanos(span: Duration) -> u64 {
    span.as_secs()
        .saturating_mul(1_000_000_000)
        .saturating_add(u64::from(span.subsec_nanos()))
}
