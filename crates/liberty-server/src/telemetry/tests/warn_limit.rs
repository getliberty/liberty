//! The `warn` rate limit: 10,000 shed requests write a few lines, the
//! rest are counted; `info` is never limited.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use liberty_api::telemetry::{Attribute, Recorder};
use liberty_core::telemetry::{Counter, Histogram};
use liberty_core::{Limits, TelemetryLimits};

use super::super::logs::WarnLimit;
use super::super::logs::{LogFormat, Logging};
use super::Lines;

/// Counts `liberty.log.suppressed`.
#[derive(Debug, Default)]
struct Suppressed(AtomicU64);

impl Recorder for Suppressed {
    fn add(&self, counter: Counter, value: u64, _: &[Attribute]) {
        assert_eq!(counter, Counter::LogSuppressed);
        self.0.fetch_add(value, Ordering::Relaxed);
    }

    fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {}
}

#[test]
fn ten_thousand_shed_requests_write_at_most_the_burst() {
    let limits = TelemetryLimits {
        warn_window: Duration::from_secs(3600),
        ..Limits::DEFAULT.telemetry
    };
    let suppressed = Arc::new(Suppressed::default());
    let counts: Arc<dyn Recorder> = suppressed.clone();
    let lines = Lines::default();
    let writer = lines.clone();
    let logging = Logging::new(LogFormat::Text, Some("info".into())).unwrap();
    let limit = WarnLimit::new(limits, Some(counts));
    let subscriber = logging.subscriber(Vec::new(), limit, move || writer.clone(), false);
    tracing::dispatcher::with_default(&tracing::Dispatch::new(subscriber), || {
        for _ in 0..10_000 {
            tracing::warn!("no database connection; shedding the request");
        }
        tracing::error!("another call site");
        for _ in 0..100 {
            tracing::info!("info is not limited");
        }
    });
    let lines = lines.lines();
    let burst = usize::try_from(limits.warn_burst).unwrap();
    let shed = lines
        .iter()
        .filter(|line| line.contains("shedding"))
        .count();
    assert_eq!(shed, burst, "{lines:?}");
    assert_eq!(
        lines.iter().filter(|line| line.contains("another")).count(),
        1
    );
    assert_eq!(
        lines.iter().filter(|line| line.contains("info is")).count(),
        100
    );
    assert_eq!(
        suppressed.0.load(Ordering::Relaxed),
        10_000 - u64::from(limits.warn_burst)
    );
}

#[test]
fn a_call_site_writes_again_in_its_next_window() {
    let limits = TelemetryLimits {
        warn_burst: 1,
        warn_window: Duration::from_millis(50),
        ..Limits::DEFAULT.telemetry
    };
    let lines = Lines::default();
    let writer = lines.clone();
    let logging = Logging::new(LogFormat::Text, Some("info".into())).unwrap();
    let limit = WarnLimit::new(limits, None);
    let subscriber = logging.subscriber(Vec::new(), limit, move || writer.clone(), false);
    tracing::dispatcher::with_default(&tracing::Dispatch::new(subscriber), || {
        for round in 0..2 {
            for _ in 0..5 {
                tracing::warn!(round, "overloaded");
            }
            std::thread::sleep(Duration::from_millis(60));
        }
    });
    assert_eq!(lines.lines().len(), 2, "{:?}", lines.lines());
}
