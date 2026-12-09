//! The node's one `LISTEN` session (W5 brief §1.3): it only wakes
//! tailers, never reads the log, so the notify queue is always drained. A
//! lost session or a payload it cannot read wakes every tailer; while the
//! session is down, tailers keep their poll, so delivery slows to the poll
//! period and never stops. Human review: concurrency.

use std::sync::Weak;
use std::time::Duration;

use liberty_core::{Backoff, Jitter};
use liberty_store::{LogWake, Store};

use crate::tail::registry::Tailers;

/// The wait before reopening a failed session: 100 ms doubling to 5 s,
/// with equal jitter. Every node's session fails at the same moment when
/// the database restarts; jitter keeps them from reconnecting in step.
pub(crate) const REOPEN: Backoff =
    Backoff::doubling(Duration::from_millis(100), Duration::from_secs(5))
        .with_jitter(Jitter::Equal);
/// How long a session must last before a failure counts as new: one that
/// opens and fails at once (a flapping server) keeps backing off.
pub(crate) const STABLE: Duration = Duration::from_secs(30);

/// Wakes the tailers of `tailers` on every `NOTIFY`, until the hub is gone.
pub(crate) async fn run(store: Store, tailers: Weak<Tailers>) {
    let mut retry = REOPEN.retry();
    loop {
        let mut wakes = match store.log_wakes().await {
            Ok(wakes) => wakes,
            Err(error) => {
                let delay = retry.next_delay();
                tracing::error!(
                    error.type = %error.error_type(), %error, retry_in = ?delay,
                    "opening the listener wake-up session failed; tailers poll meanwhile"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
        };
        let opened = tokio::time::Instant::now();
        // Notifications sent before the session opened are lost.
        if !wake(&tailers, None) {
            return;
        }
        let error = loop {
            let target = match wakes.next().await {
                Ok(LogWake::Dataset(id)) => Some(id),
                Ok(LogWake::Reconnected) => None,
                Ok(LogWake::Unparsable(payload)) => {
                    tracing::warn!(%payload, "a listener wake-up names no dataset; waking all");
                    None
                }
                Err(error) => break error,
            };
            if !wake(&tailers, target) {
                return;
            }
        };
        if opened.elapsed() >= STABLE {
            retry.reset();
        }
        let delay = retry.next_delay();
        tracing::error!(
            error.type = %error.error_type(), %error, retry_in = ?delay,
            "the listener wake-up session failed; reopening"
        );
        tokio::time::sleep(delay).await;
    }
}

/// Wakes the tailer of dataset `target`, or every tailer; `false` once the
/// hub is gone.
fn wake(tailers: &Weak<Tailers>, target: Option<i32>) -> bool {
    let Some(tailers) = tailers.upgrade() else {
        return false;
    };
    tailers.wake(target);
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::REOPEN;

    fn waits(pick: fn(Duration) -> Duration) -> Vec<Duration> {
        let mut retry = REOPEN.retry_with(pick);
        (0..8).map(|_| retry.next_delay()).collect()
    }

    /// The reopen schedule: 100 ms doubling to 5 s (the ceilings), each
    /// wait drawn from the upper half of its ceiling.
    #[test]
    fn reopening_backs_off_from_100_ms_to_5_s() {
        let ms = Duration::from_millis;
        assert_eq!(
            waits(|span| span),
            [
                ms(100),
                ms(200),
                ms(400),
                ms(800),
                ms(1_600),
                ms(3_200),
                ms(5_000),
                ms(5_000)
            ]
        );
        assert_eq!(
            waits(|_| Duration::ZERO),
            [
                ms(50),
                ms(100),
                ms(200),
                ms(400),
                ms(800),
                ms(1_600),
                ms(2_500),
                ms(2_500)
            ]
        );
    }
}
