//! Management rate limits in fixed memory: per caller (a principal, and
//! separately a client address) and per effect class, a quota per window
//! (`ManagementLimits`).
//!
//! Counts live in a count-min sketch, the technique of pingora's
//! `pingora-limits` (`src/estimator.rs`, `src/rate.rs`): `DEPTH` rows of
//! `WIDTH` counters, a caller's count is the minimum of its `DEPTH` cells.
//! Memory is fixed (`DEPTH × WIDTH × 8` bytes = 256 KiB) however many
//! callers there are, so a client spraying keys cannot grow it (code audit
//! row `api/per-caller-caps-recipe`); a per-caller map, as `governor`'s
//! keyed limiter keeps, would. A collision can only over-count: with
//! `WIDTH = 8192` an innocent caller's count is raised by more than
//! `e·N/WIDTH` (N: calls in the window) with probability below
//! `e^-DEPTH` ≈ 1.8 %. Rows are hashed with `SipHash` under a per-process
//! random key, so collisions cannot be chosen.
//!
//! **Counting.** As pingora does, every call adds one to each of its cells
//! (`fetch_add`) and is judged by the minimum of the counts after its own
//! increment, so K concurrent calls count K, never fewer: the count is
//! exact or over. A refused call counts too, so a caller that keeps
//! calling stays refused until the window ends. `admit` is `O(DEPTH)` per
//! caller and lock-free.
//!
//! **Windows.** Unlike pingora's rotating estimators, each cell carries its
//! window index next to its count (`window << 32 | count`), so a new
//! window needs no reset sweep: the first call to touch a stale cell
//! claims it for the current window with one compare-and-swap. A cell's
//! count would carry into its window index only past 2^32 calls in one
//! window (7·10^7 per second at a one-minute window), beyond any rate a
//! server takes. Windows are fixed, not sliding: a caller can spend one
//! quota at the end of a window and the next at the start of the following
//! one, so up to twice the quota passes in one window's length across a
//! boundary.

use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use liberty_core::ManagementLimits;

use crate::catalog::Effect;
use crate::principal::Principal;
use crate::service::ClientKey;

const DEPTH: usize = 4;
const WIDTH: usize = 8192;

/// Who a quota is counted for.
#[derive(Debug, Clone, Copy, Hash)]
pub(crate) enum Caller<'a> {
    /// A principal.
    Principal(&'a Principal),
    /// A client address.
    Client(&'a ClientKey),
}

/// The counters. A cell packs `window index << 32 | count`.
pub(crate) struct Limiter {
    limits: ManagementLimits,
    epoch: Instant,
    keys: RandomState,
    cells: Box<[AtomicU64]>,
}

impl Limiter {
    pub(crate) fn new(limits: ManagementLimits, epoch: Instant) -> Self {
        Self {
            limits,
            epoch,
            keys: RandomState::new(),
            cells: (0..DEPTH * WIDTH).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Counts one `effect` call of every caller in `callers` at `now`, and
    /// refuses it, answering how long until the window ends, when any of
    /// them is then over its quota.
    pub(crate) fn admit<'a>(
        &self,
        callers: impl IntoIterator<Item = Caller<'a>>,
        effect: Effect,
        now: Instant,
    ) -> Result<(), Duration> {
        let quota = match effect {
            Effect::Read => self.limits.reads,
            Effect::Write => self.limits.writes,
            Effect::Destructive => self.limits.destructive,
        };
        let window = self.window_of(now);
        let mut over = false;
        for caller in callers {
            let count = self
                .cells_of(&caller, effect)
                .map(|cell| Self::count(&self.cells[cell], window))
                .into_iter()
                .fold(u32::MAX, u32::min);
            over |= count > quota;
        }
        if over {
            Err(self.window_end(window).saturating_duration_since(now))
        } else {
            Ok(())
        }
    }

    /// Adds this call to `cell` and answers the cell's count in `window`
    /// after it.
    fn count(cell: &AtomicU64, window: u32) -> u32 {
        let (stamped, count) = unpack(cell.fetch_add(1, Ordering::Relaxed));
        if stamped >= window {
            // Current, or claimed by a call stamped in a later window: ours
            // counts there, over by at most one.
            return count.saturating_add(1);
        }
        // Stale: the add went to an old window. Claim the cell for this one.
        let mut seen = pack(stamped, count).wrapping_add(1);
        loop {
            match cell.compare_exchange_weak(
                seen,
                pack(window, 1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return 1,
                Err(actual) if unpack(actual).0 >= window => {
                    // Another call claimed it first: count ours on top.
                    let (_, count) = unpack(cell.fetch_add(1, Ordering::Relaxed));
                    return count.saturating_add(1);
                }
                Err(actual) => seen = actual,
            }
        }
    }

    fn window_of(&self, now: Instant) -> u32 {
        let elapsed = now.saturating_duration_since(self.epoch).as_nanos();
        let window = elapsed / self.limits.window.as_nanos().max(1);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to u32::MAX first: 2^32 windows outlast the process"
        )]
        let window = window.min(u128::from(u32::MAX)) as u32;
        window
    }

    fn window_end(&self, window: u32) -> Instant {
        self.epoch + self.limits.window.saturating_mul(window.saturating_add(1))
    }

    fn cells_of(&self, caller: &Caller<'_>, effect: Effect) -> [usize; DEPTH] {
        std::array::from_fn(|row| {
            let hash = self.keys.hash_one((row, effect, caller));
            #[expect(
                clippy::cast_possible_truncation,
                reason = "only the low bits pick a column"
            )]
            let column = hash as usize % WIDTH;
            row * WIDTH + column
        })
    }
}

const fn pack(window: u32, count: u32) -> u64 {
    (window as u64) << 32 | count as u64
}

const fn unpack(packed: u64) -> (u32, u32) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the high half is the window, the low half the count"
    )]
    let unpacked = ((packed >> 32) as u32, packed as u32);
    unpacked
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: ManagementLimits = ManagementLimits {
        window: Duration::from_secs(60),
        reads: 3,
        writes: 2,
        destructive: 1,
    };

    fn robot(id: &str) -> Principal {
        Principal::Robot(id.parse().unwrap())
    }

    #[test]
    fn refuses_at_the_quota_until_the_window_ends() {
        let epoch = Instant::now();
        let limiter = Limiter::new(LIMITS, epoch);
        let alice = robot("alice");
        let caller = [Caller::Principal(&alice)];
        let at = |secs| epoch + Duration::from_secs(secs);
        assert_eq!(limiter.admit(caller, Effect::Write, at(1)), Ok(()));
        assert_eq!(limiter.admit(caller, Effect::Write, at(2)), Ok(()));
        assert_eq!(
            limiter.admit(caller, Effect::Write, at(10)),
            Err(Duration::from_secs(50))
        );
        assert_eq!(limiter.admit(caller, Effect::Write, at(60)), Ok(()));
        assert_eq!(limiter.admit(caller, Effect::Write, at(61)), Ok(()));
        assert!(limiter.admit(caller, Effect::Write, at(62)).is_err());
    }

    #[test]
    fn effects_and_callers_count_apart() {
        let epoch = Instant::now();
        let limiter = Limiter::new(LIMITS, epoch);
        let (alice, bob) = (robot("alice"), robot("bob"));
        let local = ClientKey::LOCAL;
        let alice_alone = [Caller::Principal(&alice)];
        assert_eq!(
            limiter.admit(alice_alone, Effect::Destructive, epoch),
            Ok(())
        );
        assert!(
            limiter
                .admit(alice_alone, Effect::Destructive, epoch)
                .is_err()
        );
        assert_eq!(limiter.admit(alice_alone, Effect::Read, epoch), Ok(()));
        let bob_alone = [Caller::Principal(&bob)];
        assert_eq!(limiter.admit(bob_alone, Effect::Destructive, epoch), Ok(()));
        let here = [Caller::Client(&local)];
        assert_eq!(limiter.admit(here, Effect::Destructive, epoch), Ok(()));
    }

    #[test]
    fn a_refused_call_counts_for_every_caller() {
        let epoch = Instant::now();
        let limiter = Limiter::new(LIMITS, epoch);
        let (alice, bob) = (robot("alice"), robot("bob"));
        let shared = ClientKey::LOCAL;
        let alice_here = [Caller::Principal(&alice), Caller::Client(&shared)];
        let bob_here = [Caller::Principal(&bob), Caller::Client(&shared)];
        assert_eq!(
            limiter.admit(alice_here, Effect::Destructive, epoch),
            Ok(())
        );
        assert!(limiter.admit(bob_here, Effect::Destructive, epoch).is_err());
        assert!(
            limiter
                .admit([Caller::Principal(&bob)], Effect::Destructive, epoch)
                .is_err(),
            "bob's refused call used his quota"
        );
    }

    #[test]
    fn parallel_calls_count_one_each() {
        const THREADS: u32 = 8;
        const CALLS: u32 = 500;
        let epoch = Instant::now();
        let limits = ManagementLimits {
            reads: THREADS * CALLS,
            ..LIMITS
        };
        let limiter = Limiter::new(limits, epoch);
        let alice = robot("alice");
        let caller = [Caller::Principal(&alice)];
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    for _ in 0..CALLS {
                        assert_eq!(limiter.admit(caller, Effect::Read, epoch), Ok(()));
                    }
                });
            }
        });
        assert!(
            limiter.admit(caller, Effect::Read, epoch).is_err(),
            "{} parallel calls counted fewer",
            THREADS * CALLS
        );
    }

    #[test]
    fn a_stale_cell_is_claimed_by_parallel_calls_exactly() {
        const THREADS: u32 = 8;
        let epoch = Instant::now();
        let limits = ManagementLimits {
            reads: THREADS,
            ..LIMITS
        };
        let limiter = Limiter::new(limits, epoch);
        let alice = robot("alice");
        let caller = [Caller::Principal(&alice)];
        for _ in 0..THREADS {
            assert_eq!(limiter.admit(caller, Effect::Read, epoch), Ok(()));
        }
        let next = epoch + LIMITS.window;
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| assert_eq!(limiter.admit(caller, Effect::Read, next), Ok(())));
            }
        });
        assert!(limiter.admit(caller, Effect::Read, next).is_err());
    }

    #[test]
    /// Keys are hashed with a per-process random key, so this can fail only
    /// when all four of alice's cells collide with one of 200 others:
    /// `(1 - e^(-200/8192))^4` ≈ 3.4e-7 per run.
    fn many_callers_do_not_crowd_out_one() {
        let epoch = Instant::now();
        let limiter = Limiter::new(LIMITS, epoch);
        let others: Vec<Principal> = (0..200).map(|n| robot(&format!("r{n}"))).collect();
        for other in &others {
            let caller = [Caller::Principal(other)];
            assert_eq!(limiter.admit(caller, Effect::Read, epoch), Ok(()));
        }
        let alice = robot("alice");
        for _ in 0..LIMITS.reads {
            let caller = [Caller::Principal(&alice)];
            assert_eq!(limiter.admit(caller, Effect::Read, epoch), Ok(()));
        }
    }
}
