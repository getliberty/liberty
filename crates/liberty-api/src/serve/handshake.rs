//! [`HandshakeFailures`]: failed TLS handshakes, summed up at warn at most
//! once per [`SUMMARY_EVERY`] (each failure's reason stays at debug), so a
//! wrong certificate or a client that does not trust it is visible
//! without one log line per connection. O(1) per failure.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// The shortest time between two summaries.
pub(super) const SUMMARY_EVERY: Duration = Duration::from_secs(60);

/// The failed handshakes since the last summary.
#[derive(Debug)]
pub(super) struct HandshakeFailures {
    window: Mutex<Window>,
}

#[derive(Debug)]
struct Window {
    since: Instant,
    count: u64,
}

/// A summary due now: `count` failures over `over`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Summary {
    pub(super) count: u64,
    pub(super) over: Duration,
}

impl HandshakeFailures {
    /// No failures yet; the first window starts at `now`.
    pub(super) fn new(now: Instant) -> Self {
        Self {
            window: Mutex::new(Window {
                since: now,
                count: 0,
            }),
        }
    }

    /// Counts one failure at `now`; the summary when one is due (the
    /// window is then restarted).
    pub(super) fn record(&self, now: Instant) -> Option<Summary> {
        // A panic elsewhere cannot leave a half-updated counter: both
        // fields are plain values, so the data is still usable.
        let mut window = self.window.lock().unwrap_or_else(PoisonError::into_inner);
        window.count += 1;
        let over = now.saturating_duration_since(window.since);
        if over < SUMMARY_EVERY {
            return None;
        }
        let summary = Summary {
            count: window.count,
            over,
        };
        *window = Window {
            since: now,
            count: 0,
        };
        Some(summary)
    }

    /// Records a failure with `reason` from `peer`: at debug always, and
    /// the summary at warn when one is due.
    pub(super) fn log(&self, reason: &dyn std::fmt::Display, peer: &dyn std::fmt::Debug) {
        tracing::debug!(%reason, ?peer, "TLS handshake failed");
        if let Some(Summary { count, over }) = self.record(Instant::now()) {
            tracing::warn!(
                failures = count,
                over = ?over,
                "TLS handshakes failed (a name the certificate does not cover, a client that does \
                 not trust it, or not TLS); each reason is logged at debug"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_summed_up_at_most_once_per_window() {
        let start = Instant::now();
        let failures = HandshakeFailures::new(start);
        assert_eq!(failures.record(start), None);
        assert_eq!(failures.record(start + SUMMARY_EVERY / 2), None);
        let at = start + SUMMARY_EVERY;
        assert_eq!(
            failures.record(at),
            Some(Summary {
                count: 3,
                over: SUMMARY_EVERY
            })
        );
        assert_eq!(failures.record(at + Duration::from_secs(1)), None);
        let later = at + SUMMARY_EVERY * 10;
        assert_eq!(
            failures.record(later),
            Some(Summary {
                count: 2,
                over: SUMMARY_EVERY * 10
            })
        );
    }
}
