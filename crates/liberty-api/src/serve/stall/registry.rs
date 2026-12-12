//! The [`Stalls`] registry of one connection: its clock, whether a write
//! waits for the socket, and how each open response body is being taken
//! ([`Registration`]); [`Stalls::stalled`] applies the socket and body
//! rules, [`Registration::too_slow`] the rate rule.
//!
//! **What the rate counts:** bytes handed to hyper, not bytes the client
//! received. hyper's write queue and the kernel's socket buffers of both
//! ends (together up to a few MiB) take data the client has not read yet,
//! so they act as credit: a client slower than the rate is noticed only
//! once that credit is spent (with a 256 KiB/s rate, a 155 KB/s reader was
//! dropped after about 12 s). The body wrapper hands hyper at most
//! [`MAX_CHUNK`](crate::serve::body) bytes per frame, so the credit is
//! never a whole large response.
//!
//! **Which rule binds at the defaults:** a body that is taken at all is
//! taken one 16 KiB chunk at a time, and the stall rule wants one within
//! `response_write_stall` (30 s), so a body slower than about 546 B/s is
//! dropped by the stall rule; the rate (240 B/s) binds only when
//! `response_write_stall` is set longer than chunk / rate (about 68 s).
//!
//! Cost: atomics only on the hot path (two to four relaxed operations per
//! frame and per write); one lock per response to register it and one when
//! it is dropped, which also forgets it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use liberty_core::MinDataRate;
use tokio::time::Instant;

use super::deadline::{CompletionDeadline, Deadlines};

/// The socket and the open response bodies of one connection.
#[derive(Clone)]
pub(in crate::serve) struct Stalls(Arc<Shared>);

struct Shared {
    clock: Clock,
    /// Since when a write has been waiting ([`Clock`] time; 0: none is).
    blocked: AtomicU64,
    bodies: Mutex<HashMap<u64, Arc<Progress>>>,
    next_id: AtomicU64,
    /// Responses that must be sent whole by a deadline.
    deadlines: Deadlines,
}

/// Microseconds since the connection opened, plus one, so 0 means "never".
struct Clock(Instant);

impl Clock {
    fn at(&self, instant: Instant) -> u64 {
        let since = instant.saturating_duration_since(self.0);
        since
            .as_secs()
            .saturating_mul(1_000_000)
            .saturating_add(u64::from(since.subsec_micros()))
            .saturating_add(1)
    }

    fn now(&self) -> u64 {
        self.at(Instant::now())
    }
}

/// How one response body is being taken.
pub(in crate::serve) struct Progress {
    /// When hyper last took a frame ([`Clock`] time).
    taken: AtomicU64,
    /// Since when data of the body has waited without a break ([`Clock`]
    /// time; 0: the body waits on its own data or has ended).
    waiting: AtomicU64,
    /// Bytes taken since `waiting` began.
    taken_bytes: AtomicU64,
}

/// One registered body; dropping it forgets the body.
pub(in crate::serve) struct Registration {
    stalls: Stalls,
    id: u64,
    progress: Arc<Progress>,
}

/// The rule that found a connection stalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::serve) enum Stall {
    /// A write waited for the kernel.
    Socket,
    /// A response body's data waited with no frame taken.
    Body,
    /// A response's bytes were still unsent at its completion deadline
    /// (`min_result_rate`).
    Deadline,
}

impl std::fmt::Display for Stall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Socket => "socket write stalled",
            Self::Body => "response body stalled",
            Self::Deadline => "response not sent by its deadline (min_result_rate)",
        })
    }
}

impl Stalls {
    pub(in crate::serve) fn new() -> Self {
        Self(Arc::new(Shared {
            clock: Clock(Instant::now()),
            blocked: AtomicU64::new(0),
            bodies: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            deadlines: Deadlines::default(),
        }))
    }

    /// A new response body, handed to the connection now: its data waits
    /// until hyper takes the first frame.
    pub(in crate::serve) fn register(&self) -> Registration {
        let now = self.0.clock.now();
        let progress = Arc::new(Progress {
            taken: AtomicU64::new(now),
            waiting: AtomicU64::new(now),
            taken_bytes: AtomicU64::new(0),
        });
        let id = self.0.next_id.fetch_add(1, Relaxed);
        lock(&self.0.bodies).insert(id, Arc::clone(&progress));
        Registration {
            stalls: self.clone(),
            id,
            progress,
        }
    }

    /// Watches a response's completion deadline until its bytes are gone.
    pub(in crate::serve) fn finish_by(&self, deadline: CompletionDeadline) {
        self.0.deadlines.watch(deadline);
    }

    /// The rule by which, at `now`, a write has waited or a body has
    /// stalled for `limit`, or a response is past its completion deadline;
    /// `None` when none has.
    pub(in crate::serve) fn stalled(&self, limit: Duration, now: Instant) -> Option<Stall> {
        if self.0.deadlines.passed(now) {
            return Some(Stall::Deadline);
        }
        let now = self.0.clock.at(now);
        let waited = |since: u64| Duration::from_micros(now.saturating_sub(since));
        let blocked = self.0.blocked.load(Relaxed);
        if blocked != 0 && waited(blocked) >= limit {
            return Some(Stall::Socket);
        }
        let stalled = lock(&self.0.bodies).values().any(|body| {
            let waiting = body.waiting.load(Relaxed);
            waiting != 0 && waited(body.taken.load(Relaxed).max(waiting)) >= limit
        });
        stalled.then_some(Stall::Body)
    }

    /// Records a write's outcome: pending starts the clock (unless it
    /// runs), anything else stops it.
    pub(super) fn wrote<T>(&self, outcome: Poll<T>) -> Poll<T> {
        let blocked = &self.0.blocked;
        if outcome.is_pending() {
            if blocked.load(Relaxed) == 0 {
                blocked.store(self.0.clock.now(), Relaxed);
            }
        } else if blocked.load(Relaxed) != 0 {
            blocked.store(0, Relaxed);
        }
        outcome
    }
}

impl Registration {
    /// Whether the body's data, waiting since its clock started, has been
    /// taken below `rate` (only after the rate's grace).
    pub(in crate::serve) fn too_slow(&self, rate: MinDataRate) -> bool {
        let waiting = self.progress.waiting.load(Relaxed);
        if waiting == 0 {
            return false;
        }
        let now = self.stalls.0.clock.now();
        let waited = Duration::from_micros(now.saturating_sub(waiting));
        rate.too_slow(self.progress.taken_bytes.load(Relaxed), waited)
    }

    /// hyper took the last frame, of `bytes` bytes.
    pub(in crate::serve) fn taken(&self, bytes: u64) {
        let progress = &self.progress;
        progress.taken.store(self.stalls.0.clock.now(), Relaxed);
        progress.taken_bytes.fetch_add(bytes, Relaxed);
    }

    /// The body produced a frame: it waits for hyper (and the clock of
    /// the rate starts, unless it runs).
    pub(in crate::serve) fn produced(&self) {
        let waiting = &self.progress.waiting;
        if waiting.load(Relaxed) == 0 {
            self.progress.taken_bytes.store(0, Relaxed);
            waiting.store(self.stalls.0.clock.now(), Relaxed);
        }
    }

    /// The body waits on its own data, or has ended: nothing of it waits.
    pub(in crate::serve) fn idle(&self) {
        self.progress.waiting.store(0, Relaxed);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.stalls.0.bodies).remove(&self.id);
    }
}

/// The map behind this lock has no invariant a panic could break, so a
/// poisoned lock is used as it is.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use super::*;

    const STALL: Duration = Duration::from_secs(10);

    const RATE: MinDataRate = MinDataRate {
        bytes_per_second: NonZeroU64::new(100).unwrap(),
        grace: Duration::from_secs(2),
    };

    #[test]
    fn a_body_stalls_once_its_data_waits_untaken_for_the_limit() {
        let stalls = Stalls::new();
        let body = stalls.register();
        let start = Instant::now();
        // Handed over: waits for the first take.
        assert_eq!(stalls.stalled(STALL, start + STALL / 2), None);
        assert_eq!(stalls.stalled(STALL, start + STALL), Some(Stall::Body));
        // Waiting on its own data (a listener between events) is no stall.
        body.idle();
        assert_eq!(stalls.stalled(STALL, start + STALL * 2), None);
        body.produced();
        body.taken(1 << 20);
        let now = Instant::now();
        assert_eq!(stalls.stalled(STALL, now + STALL / 2), None);
        assert_eq!(stalls.stalled(STALL, now + STALL), Some(Stall::Body));
        // A dropped body is forgotten at once.
        drop(body);
        assert!(lock(&stalls.0.bodies).is_empty());
    }

    // Paused time: `too_slow` reads the clock.
    #[tokio::test(start_paused = true)]
    async fn a_body_taken_below_the_rate_is_too_slow() {
        let stalls = Stalls::new();
        let body = stalls.register();
        body.taken(150);
        // 150 B in 1.5 s: below 100 B/s, but within the grace.
        tokio::time::advance(Duration::from_millis(1500)).await;
        assert!(!body.too_slow(RATE));
        // 150 B in 2 s: below.
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(body.too_slow(RATE));
        body.taken(1000);
        assert!(!body.too_slow(RATE));
        // Waiting on its own data is never too slow.
        body.idle();
        tokio::time::advance(STALL).await;
        assert!(!body.too_slow(RATE));
    }

    #[test]
    fn the_socket_stalls_while_a_write_waits() {
        let stalls = Stalls::new();
        let start = Instant::now();
        // An idle socket is no stall.
        assert_eq!(stalls.stalled(STALL, start + STALL * 2), None);
        assert!(stalls.wrote(Poll::<()>::Pending).is_pending());
        // The clock runs from the first pending write, not the last.
        assert!(stalls.wrote(Poll::<()>::Pending).is_pending());
        assert_eq!(
            stalls.stalled(STALL, start + STALL * 2),
            Some(Stall::Socket)
        );
        assert!(stalls.wrote(Poll::Ready(())).is_ready());
        assert_eq!(stalls.stalled(STALL, Instant::now() + STALL * 2), None);
    }
}
