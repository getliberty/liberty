//! [`SystemClock`]: the one adapter of the wall-clock port
//! ([`liberty_core::Clock`]) that reads the host's clock. It lives here,
//! the lowest crate every clock reader (store, auth, manage, api, server)
//! depends on, because core reads no clock itself.

use std::future::Future;
use std::time::Duration;

use liberty_core::Clock;
use time::OffsetDateTime;

use crate::error::StoreError;

/// The host's wall clock, in UTC.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}

/// Runs a bounded background worker `step` until `shutdown` completes. When
/// `step` returns `Ok(true)` (`has_more`), the next pass runs immediately
/// (checking `shutdown` between passes); on `Ok(false)` it sleeps `period`
/// (interruptible by `shutdown`). Any [`StoreError`] propagates immediately.
pub(crate) async fn poll_until_shutdown<F, Fut>(
    period: Duration,
    shutdown: impl Future<Output = ()> + Send,
    mut step: F,
) -> Result<(), StoreError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool, StoreError>>,
{
    tokio::pin!(shutdown);
    loop {
        let has_more = tokio::select! {
            biased;
            () = &mut shutdown => return Ok(()),
            res = step() => res?,
        };
        if has_more {
            continue;
        }
        tokio::select! {
            biased;
            () = &mut shutdown => return Ok(()),
            () = tokio::time::sleep(period) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use liberty_core::Clock;

    use super::SystemClock;

    #[test]
    fn the_system_clock_reads_the_host_time_in_utc() {
        let before = SystemTime::now();
        let read = SystemTime::from(SystemClock.now());
        let after = SystemTime::now();
        assert!(before <= read && read <= after + Duration::from_millis(1));
        assert!(SystemClock.now().offset().is_utc());
        SystemClock.timestamp().unwrap();
    }
}
