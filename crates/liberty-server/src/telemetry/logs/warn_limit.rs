//! [`WarnLimit`]: at most `warn_burst` `warn` and `error` events per call
//! site per `warn_window` (`TelemetryLimits`), for every layer at once
//! (stdout and the log bridge); the rest are counted on
//! `liberty.log.suppressed`. An overload sheds every request with a
//! `warn` line (no connection, no query slot); without the limit, logging
//! those lines would add load exactly when the host has none to spare.
//! Vector's `tracing-limit` works the same way, per call site.
//!
//! The state is one entry per call site that has written a `warn` or
//! `error` event (a static, bounded set) behind a mutex, taken only for
//! such events: `O(1)` expected per event, nothing for `info` and below.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use liberty_api::telemetry::Recorder;
use liberty_core::TelemetryLimits;
use liberty_core::telemetry::Counter;
use tracing::callsite::Identifier;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// The rate limit on `warn` and `error` events, per call site.
#[derive(Debug)]
pub(crate) struct WarnLimit {
    burst: u32,
    window: Duration,
    sites: Mutex<HashMap<Identifier, Window>>,
    /// Where suppressed events are counted (none without metrics export).
    counts: Option<Arc<dyn Recorder>>,
}

/// One call site's current window.
#[derive(Debug, Clone, Copy)]
struct Window {
    opened: Instant,
    written: u32,
}

impl WarnLimit {
    /// The limit `limits` set, counting suppressed events into `counts`.
    pub(crate) fn new(limits: TelemetryLimits, counts: Option<Arc<dyn Recorder>>) -> Self {
        Self {
            burst: limits.warn_burst,
            window: limits.warn_window,
            sites: Mutex::new(HashMap::new()),
            counts,
        }
    }

    /// Whether the call site `site` may write one more event `now`.
    fn admit(&self, site: Identifier, now: Instant) -> bool {
        // A panic while holding the lock leaves the counts usable: they
        // are plain numbers, never half-written.
        let mut sites = self.sites.lock().unwrap_or_else(PoisonError::into_inner);
        let window = sites.entry(site).or_insert(Window {
            opened: now,
            written: 0,
        });
        if now.duration_since(window.opened) >= self.window {
            *window = Window {
                opened: now,
                written: 0,
            };
        }
        window.written = window.written.saturating_add(1);
        window.written <= self.burst
    }
}

impl<S: Subscriber> Layer<S> for WarnLimit {
    fn event_enabled(&self, event: &Event<'_>, _: Context<'_, S>) -> bool {
        let metadata = event.metadata();
        // `Level` orders by verbosity: `warn` and `error` are at most WARN.
        if *metadata.level() > Level::WARN {
            return true;
        }
        let admitted = self.admit(metadata.callsite(), Instant::now());
        if !admitted && let Some(counts) = &self.counts {
            counts.add(Counter::LogSuppressed, 1, &[]);
        }
        admitted
    }
}
