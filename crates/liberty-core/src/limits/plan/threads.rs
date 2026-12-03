//! [`ThreadPlan`]: the threads sized from the host's CPUs, so no pool runs
//! more threads than the work it is gated by can use (audit row
//! `server/default-budgets-oversubscribe-hosts`). An operator's value
//! always wins over the plan.
//!
//! | Threads | Planned | Default on 4 CPUs |
//! |---|---|---|
//! | Tokio workers | one per CPU (Tokio's own default) | 4 |
//! | Tokio blocking pool (`max_blocking_threads`) | the read pool + compute permits + password verifications + [`ThreadPlan::BLOCKING_HEADROOM`] | 32 + 4 + 4 + 16 = 56 |
//! | image encoders | [`ThreadPlan::THREADS_PER_ENCODE`] per compute permit | 4 |
//!
//! Every long blocking task holds a gate the plan counts: a GROQ
//! evaluation (or any work under a store slot) holds a read connection, an
//! image job a compute permit (its encoder runs on that thread, never on a
//! pool of its own), a password check a verify permit. The headroom is for
//! the short blocking work no gate counts (file and DNS work, large request
//! bodies parsed off the runtime, webhook rule checks), so a full set of
//! gated tasks never makes it wait. Blocking threads start on demand and
//! exit after Tokio's idle keep-alive (10 s), so the cap costs nothing
//! while idle; Tokio's default of 512 bounds nothing on a small host.

use std::num::NonZeroUsize;

use crate::limits::Limits;

/// Threads an operator set; `None` leaves them to the plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ThreadOverrides {
    /// Tokio worker threads.
    pub workers: Option<NonZeroUsize>,
    /// Tokio's blocking pool cap.
    pub blocking: Option<NonZeroUsize>,
}

/// The threads for one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThreadPlan {
    /// The CPUs planned for: the host's, else
    /// [`ThreadPlan::UNKNOWN_HOST_CPUS`].
    pub cpus: NonZeroUsize,
    /// Tokio worker threads.
    pub workers: NonZeroUsize,
    /// Tokio's blocking pool cap (`max_blocking_threads`).
    pub blocking: NonZeroUsize,
    /// Image jobs at once (`assets.compute_permits` on `cpus`), each on one
    /// blocking thread with its encoder: [`ThreadPlan::THREADS_PER_ENCODE`]
    /// each, so this many encoder threads at most.
    pub compute: NonZeroUsize,
}

impl ThreadPlan {
    /// The CPUs planned for when the host's cannot be read: one, as Tokio
    /// assumes then.
    pub const UNKNOWN_HOST_CPUS: NonZeroUsize = NonZeroUsize::MIN;

    /// Blocking threads beyond the gated work: short tasks no gate counts.
    pub const BLOCKING_HEADROOM: NonZeroUsize = NonZeroUsize::MIN.saturating_add(15);

    /// The threads one image encode runs on: its caller's, the blocking
    /// thread its compute permit pays for (`liberty-image` pins the AVIF
    /// encoder to it; no encoder starts a pool of its own).
    pub const THREADS_PER_ENCODE: NonZeroUsize = NonZeroUsize::MIN;

    /// The plan for a host with `cpus` CPUs (`None`: unknown) under
    /// `limits` (its read pool, compute and verify permits), keeping
    /// `overrides`. `O(1)`.
    pub fn for_host(
        cpus: Option<NonZeroUsize>,
        limits: &Limits,
        overrides: ThreadOverrides,
    ) -> Self {
        let cpus = cpus.unwrap_or(Self::UNKNOWN_HOST_CPUS);
        let compute = limits.assets.compute_permits.resolve(cpus);
        // Lossless: a `u32` fits a `usize` on every supported target.
        let read_pool = limits.database.max_connections as usize;
        let gated = read_pool
            .saturating_add(compute.get())
            .saturating_add(limits.auth.verify_permits);
        Self {
            cpus,
            workers: overrides.workers.unwrap_or(cpus),
            blocking: overrides
                .blocking
                .unwrap_or_else(|| Self::BLOCKING_HEADROOM.saturating_add(gated)),
            compute,
        }
    }

    /// The most encoder threads at once: [`Self::THREADS_PER_ENCODE`] per
    /// compute permit. `O(1)`.
    pub const fn encoder_threads(&self) -> NonZeroUsize {
        self.compute.saturating_mul(Self::THREADS_PER_ENCODE)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::{ThreadOverrides, ThreadPlan};
    use crate::limits::Limits;

    fn plan(cpus: usize) -> ThreadPlan {
        ThreadPlan::for_host(
            NonZeroUsize::new(cpus),
            &Limits::DEFAULT,
            ThreadOverrides::default(),
        )
    }

    /// The table in this module's header, per host size: (workers,
    /// blocking cap, encoder threads).
    #[test]
    fn the_threads_per_host_size() {
        let row = |cpus| {
            let plan = plan(cpus);
            (
                plan.workers.get(),
                plan.blocking.get(),
                plan.encoder_threads().get(),
            )
        };
        assert_eq!(row(1), (1, 53, 1));
        assert_eq!(row(2), (2, 54, 2));
        assert_eq!(row(4), (4, 56, 4));
        assert_eq!(row(16), (16, 68, 16));
        assert_eq!(plan(0).cpus, ThreadPlan::UNKNOWN_HOST_CPUS);
    }

    /// Every gated blocking task has its thread, with the headroom left
    /// over; encoders never outnumber the compute permits.
    #[test]
    fn the_blocking_cap_covers_every_gate() {
        for cpus in [1, 2, 4, 16, 256] {
            let plan = plan(cpus);
            let limits = Limits::DEFAULT;
            let gated = limits.database.max_connections as usize
                + plan.compute.get()
                + limits.auth.verify_permits;
            assert_eq!(
                plan.blocking.get(),
                gated + ThreadPlan::BLOCKING_HEADROOM.get()
            );
            assert!(plan.encoder_threads() <= plan.compute);
        }
    }

    /// An operator's value is kept exactly.
    #[test]
    fn an_operator_value_wins() {
        let three = NonZeroUsize::new(3).unwrap();
        let overrides = ThreadOverrides {
            workers: Some(three),
            blocking: Some(three),
        };
        let plan = ThreadPlan::for_host(NonZeroUsize::new(8), &Limits::DEFAULT, overrides);
        assert_eq!((plan.workers, plan.blocking), (three, three));
        assert_eq!(plan.compute.get(), 8);
    }
}
