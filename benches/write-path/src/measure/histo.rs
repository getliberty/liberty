//! HDR latency histograms (microseconds, 3 significant figures) and their
//! summary rows.

use std::time::{Duration, Instant};

use anyhow::Result;
use hdrhistogram::Histogram;

/// A latency histogram: 1 µs to 10 min at 3 significant figures.
#[derive(Debug, Clone)]
pub(crate) struct Latency(Histogram<u64>);

impl Latency {
    /// An empty histogram.
    pub(crate) fn new() -> Result<Self> {
        Ok(Self(Histogram::new_with_bounds(1, 600_000_000, 3)?))
    }

    /// Records `d` (values beyond 10 min saturate at the bound).
    pub(crate) fn record(&mut self, d: Duration) {
        self.0
            .saturating_record(d.as_micros().clamp(1, 600_000_000) as u64);
    }

    /// Records a plain count (batch sizes) in the same structure.
    pub(crate) fn record_count(&mut self, n: u64) {
        self.0.saturating_record(n.max(1));
    }

    /// Samples recorded.
    pub(crate) fn len(&self) -> u64 {
        self.0.len()
    }

    /// The summary row of this histogram read as milliseconds.
    pub(crate) fn summary(&self, name: &str) -> Summary {
        let ms = |micros: u64| micros as f64 / 1000.0;
        Summary {
            name: name.to_owned(),
            n: self.0.len(),
            p50: ms(self.0.value_at_quantile(0.50)),
            p90: ms(self.0.value_at_quantile(0.90)),
            p99: ms(self.0.value_at_quantile(0.99)),
            p999: ms(self.0.value_at_quantile(0.999)),
            max: ms(self.0.max()),
        }
    }

    /// p50 / p99 / max of a count histogram, unscaled.
    pub(crate) fn counts(&self) -> (u64, u64, u64) {
        (
            self.0.value_at_quantile(0.5),
            self.0.value_at_quantile(0.99),
            self.0.max(),
        )
    }
}

/// One latency row, milliseconds.
#[derive(Debug, Clone)]
pub(crate) struct Summary {
    pub(crate) name: String,
    pub(crate) n: u64,
    pub(crate) p50: f64,
    pub(crate) p90: f64,
    pub(crate) p99: f64,
    pub(crate) p999: f64,
    pub(crate) max: f64,
}

impl Summary {
    /// The markdown table header for [`Summary::row`].
    pub(crate) const HEADER: &'static str = "| metric | n | p50 ms | p90 ms | p99 ms | p99.9 ms | max ms |\n|---|---:|---:|---:|---:|---:|---:|";

    /// One markdown table row.
    pub(crate) fn row(&self) -> String {
        format!(
            "| {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |",
            self.name, self.n, self.p50, self.p90, self.p99, self.p999, self.max
        )
    }
}

/// One clock for the generator, sequencer histograms and 10 Hz samples.
/// The origin is chosen after all pools and side connections are ready.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Schedule {
    pub(crate) start: Instant,
    pub(crate) warmup: Duration,
    pub(crate) measured: Duration,
}

impl Schedule {
    const MINUTE: Duration = Duration::from_secs(60);

    pub(crate) fn minutes(self) -> Result<usize> {
        Ok(usize::try_from(
            self.measured.as_nanos().div_ceil(Self::MINUTE.as_nanos()),
        )?)
    }

    pub(crate) fn total(self) -> Duration {
        self.warmup + self.measured
    }

    /// The half-open measured interval excludes warm-up and drain. Ack and G5
    /// use the transaction's scheduled time, even if delivery is delayed.
    pub(crate) fn minute(self, at: Instant) -> Result<Option<usize>> {
        let Some(elapsed) = at.checked_duration_since(self.start + self.warmup) else {
            return Ok(None);
        };
        if elapsed >= self.measured {
            return Ok(None);
        }
        Ok(Some(usize::try_from(
            elapsed.as_secs() / Self::MINUTE.as_secs(),
        )?))
    }
}

/// The histogram of minute `minute`, created (with the ones before) if new.
pub(super) fn minute_bucket(minutes: &mut Vec<Latency>, minute: usize) -> Result<&mut Latency> {
    while minutes.len() <= minute {
        minutes.push(Latency::new()?);
    }
    Ok(&mut minutes[minute])
}
