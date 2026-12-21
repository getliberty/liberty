//! How long a mirror run keeps trying a source that does not recover.

use std::time::Duration;

use liberty_core::{Backoff, Jitter, Retry};

use super::MirrorRunMode;

const BACKOFF: Backoff = Backoff::doubling(Duration::from_millis(250), Duration::from_secs(30))
    .with_jitter(Jitter::Equal);

/// Reconnects in a row without a transaction applied that a `--once` run
/// makes: about eight seconds of waiting.
const ONCE_ATTEMPTS: u32 = 5;

/// The reconnects of one run: without end for a continuous one, a bounded
/// number in a row for `--once`, which must end.
pub(super) struct Attempts {
    schedule: Retry,
    limit: Option<u32>,
    made: u32,
}

impl Attempts {
    pub(super) fn of(mode: MirrorRunMode) -> Self {
        Self {
            schedule: BACKOFF.retry(),
            limit: match mode {
                MirrorRunMode::Continuous => None,
                MirrorRunMode::Once { .. } => Some(ONCE_ATTEMPTS),
            },
            made: 0,
        }
    }

    /// The wait before the next attempt; `None` when none is left.
    pub(super) fn next_delay(&mut self) -> Option<Duration> {
        if self.limit.is_some_and(|limit| self.made >= limit) {
            return None;
        }
        self.made = self.made.saturating_add(1);
        Some(self.schedule.next_delay())
    }

    /// A transaction was applied: the source is back.
    pub(super) fn reset(&mut self) {
        self.made = 0;
        self.schedule.reset();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Attempts, MirrorRunMode, ONCE_ATTEMPTS};

    #[test]
    fn only_a_single_run_runs_out_of_attempts_and_progress_renews_them() {
        let idle_drain = Duration::ZERO;
        let mut once = Attempts::of(MirrorRunMode::Once { idle_drain });
        for _ in 0..2 {
            assert!((0..ONCE_ATTEMPTS).all(|_| once.next_delay().is_some()));
            assert_eq!(once.next_delay(), None);
            once.reset();
        }
        let mut continuous = Attempts::of(MirrorRunMode::Continuous);
        assert!((0..=ONCE_ATTEMPTS).all(|_| continuous.next_delay().is_some()));
    }
}
