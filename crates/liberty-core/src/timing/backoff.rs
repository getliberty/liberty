//! [`Backoff`]: the one retry-delay policy (initial delay, growth factor,
//! ceiling, optional [`Jitter`]), and [`Retry`], its running schedule.
//!
//! A policy is a `const` of the caller; [`Backoff::retry`] starts a schedule
//! whose [`Retry::next_delay`] answers the next wait in O(1) (one saturating
//! multiply and, with jitter, one draw of the [`JitterSource`]). Without
//! jitter the schedule is exact: `initial`, `initial × factor`, … capped at
//! `max`. With [`Jitter::Equal`] each wait is drawn from the upper half of
//! that ceiling, so instances that failed together (every node after a
//! database blip) do not retry together; with [`Jitter::Full`] from all of
//! it (racing commits re-reading apart).
//!
//! The random source is a port: production uses [`ThreadRandom`] (the
//! thread-local generator of `rand`; no clock, file or network access),
//! tests pass a closure `FnMut(Duration) -> Duration` and get a
//! deterministic schedule.

use std::time::Duration;

/// A retry-delay policy: the first wait, its growth per retry and its
/// ceiling. Every wait is at most `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Backoff {
    initial: Duration,
    factor: u32,
    max: Duration,
    jitter: Jitter,
}

/// How a wait is spread below its ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Jitter {
    /// The wait is the ceiling: an exact, deterministic schedule (a caller
    /// with a deadline it must land on).
    None,
    /// "Equal jitter": uniform in `[ceiling / 2, ceiling]`. Keeps at least
    /// half the wait (a failing peer is never hammered) and spreads callers
    /// that failed at the same moment.
    Equal,
    /// "Full jitter": uniform in `[0, ceiling]`. For short pauses between
    /// racing writers that must not re-read in lockstep, where any wait
    /// will do.
    Full,
}

/// The random source of [`Jitter`]: `pick(span)` is a duration in
/// `0..=span`, uniform for production sources. A larger answer is clamped
/// to `span`.
pub trait JitterSource {
    /// A duration in `0..=span`.
    fn pick(&mut self, span: Duration) -> Duration;
}

impl<F: FnMut(Duration) -> Duration> JitterSource for F {
    fn pick(&mut self, span: Duration) -> Duration {
        self(span)
    }
}

/// The production [`JitterSource`]: `rand`'s thread-local generator.
#[derive(Debug, Clone, Copy, Default)]
pub struct ThreadRandom;

impl JitterSource for ThreadRandom {
    fn pick(&mut self, span: Duration) -> Duration {
        // `random::<f64>()` is in [0, 1): the product stays within `span`.
        span.mul_f64(rand::random::<f64>())
    }
}

impl Backoff {
    /// Doubles from `initial` up to `max`, without jitter.
    pub const fn doubling(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            factor: 2,
            max,
            jitter: Jitter::None,
        }
    }

    /// `self` with each wait spread by `jitter`.
    #[must_use]
    pub const fn with_jitter(self, jitter: Jitter) -> Self {
        Self { jitter, ..self }
    }

    /// `self` growing by `factor` per retry (`1`: a constant wait).
    #[must_use]
    pub const fn with_factor(self, factor: u32) -> Self {
        Self { factor, ..self }
    }

    /// The first ceiling: `initial`, at most `max`.
    fn first(self) -> Duration {
        self.initial.min(self.max)
    }

    /// The ceiling after `ceiling`: `ceiling × factor`, at most `max`.
    fn grow(self, ceiling: Duration) -> Duration {
        ceiling.saturating_mul(self.factor).min(self.max)
    }

    /// A schedule of this policy drawing jitter from [`ThreadRandom`].
    pub fn retry(self) -> Retry<ThreadRandom> {
        self.retry_with(ThreadRandom)
    }

    /// A schedule of this policy drawing jitter from `source`.
    pub fn retry_with<S: JitterSource>(self, source: S) -> Retry<S> {
        Retry {
            policy: self,
            ceiling: self.first(),
            source,
        }
    }
}

/// A running [`Backoff`] schedule: the next ceiling and the jitter source.
#[derive(Debug, Clone)]
pub struct Retry<S = ThreadRandom> {
    policy: Backoff,
    ceiling: Duration,
    source: S,
}

impl<S: JitterSource> Retry<S> {
    /// The next wait, and the schedule moves one step on.
    pub fn next_delay(&mut self) -> Duration {
        let ceiling = self.ceiling;
        self.ceiling = self.policy.grow(ceiling);
        match self.policy.jitter {
            Jitter::None => ceiling,
            Jitter::Equal => {
                let floor = ceiling / 2;
                let span = ceiling.saturating_sub(floor);
                floor.saturating_add(self.source.pick(span).min(span))
            }
            Jitter::Full => self.source.pick(ceiling).min(ceiling),
        }
    }

    /// Starts the schedule over (the operation succeeded, or ran long
    /// enough to count as recovered).
    pub fn reset(&mut self) {
        self.ceiling = self.policy.first();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Backoff, Jitter, JitterSource, ThreadRandom};

    const MS: Duration = Duration::from_millis(1);

    fn schedule(policy: Backoff, source: impl JitterSource, steps: usize) -> Vec<Duration> {
        let mut retry = policy.retry_with(source);
        (0..steps).map(|_| retry.next_delay()).collect()
    }

    #[test]
    fn doubling_grows_to_the_ceiling_and_stays() {
        let policy = Backoff::doubling(MS * 100, MS * 500);
        let never = |_: Duration| -> Duration { unreachable!("no jitter") };
        assert_eq!(
            schedule(policy, never, 5),
            [MS * 100, MS * 200, MS * 400, MS * 500, MS * 500]
        );
    }

    #[test]
    fn a_factor_other_than_two_grows_by_it() {
        let policy = Backoff::doubling(MS, MS * 100).with_factor(3);
        assert_eq!(
            schedule(policy, ThreadRandom, 6),
            [MS, MS * 3, MS * 9, MS * 27, MS * 81, MS * 100]
        );
        let constant = Backoff::doubling(MS * 7, MS * 100).with_factor(1);
        assert_eq!(schedule(constant, ThreadRandom, 3), [MS * 7; 3]);
    }

    #[test]
    fn an_initial_above_the_ceiling_starts_at_the_ceiling() {
        let policy = Backoff::doubling(MS * 900, MS * 300);
        assert_eq!(policy.first(), MS * 300);
        assert_eq!(schedule(policy, ThreadRandom, 2), [MS * 300; 2]);
    }

    #[test]
    fn growth_saturates_instead_of_overflowing() {
        let policy = Backoff::doubling(Duration::MAX / 2, Duration::MAX);
        let waits = schedule(policy, ThreadRandom, 3);
        assert_eq!(waits[2], Duration::MAX);
    }

    #[test]
    fn reset_starts_the_schedule_over() {
        let mut retry = Backoff::doubling(MS * 10, MS * 80).retry();
        retry.next_delay();
        retry.next_delay();
        retry.reset();
        assert_eq!(retry.next_delay(), MS * 10);
        assert_eq!(retry.next_delay(), MS * 20);
    }

    #[test]
    fn equal_jitter_spans_the_upper_half_of_each_ceiling() {
        let policy = Backoff::doubling(MS * 100, MS * 400).with_jitter(Jitter::Equal);
        let top = |span: Duration| span;
        assert_eq!(
            schedule(policy, top, 4),
            [MS * 100, MS * 200, MS * 400, MS * 400]
        );
        let bottom = |_: Duration| Duration::ZERO;
        assert_eq!(
            schedule(policy, bottom, 4),
            [MS * 50, MS * 100, MS * 200, MS * 200]
        );
        let beyond = |span: Duration| span * 10;
        assert_eq!(schedule(policy, beyond, 2), [MS * 100, MS * 200]);
    }

    #[test]
    fn full_jitter_spans_each_whole_ceiling() {
        let policy = Backoff::doubling(MS * 20, MS * 20).with_jitter(Jitter::Full);
        assert_eq!(schedule(policy, |span: Duration| span, 3), [MS * 20; 3]);
        assert_eq!(schedule(policy, |_| Duration::ZERO, 3), [Duration::ZERO; 3]);
        assert_eq!(schedule(policy, |span: Duration| span * 10, 1), [MS * 20]);
    }

    #[test]
    fn the_thread_random_source_stays_within_the_span() {
        let policy = Backoff::doubling(MS * 100, MS * 400).with_jitter(Jitter::Equal);
        let mut retry = policy.retry();
        for ceiling in [MS * 100, MS * 200, MS * 400, MS * 400] {
            let wait = retry.next_delay();
            assert!(
                wait >= ceiling / 2 && wait <= ceiling,
                "{wait:?} of {ceiling:?}"
            );
        }
        assert!(ThreadRandom.pick(Duration::ZERO).is_zero());
    }
}
