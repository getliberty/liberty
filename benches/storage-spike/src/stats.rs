//! Latency histograms and their summary rows.

use std::time::Duration;

use anyhow::Result;
use hdrhistogram::Histogram;

/// Microsecond histogram, 3 significant figures, up to 10 minutes.
pub fn histogram() -> Result<Histogram<u64>> {
    Ok(Histogram::new_with_bounds(1, 600_000_000, 3)?)
}

pub fn record(h: &mut Histogram<u64>, d: Duration) {
    h.saturating_record(u64::try_from(d.as_micros()).unwrap_or(u64::MAX).max(1));
}

/// One result row of the report.
pub struct Summary {
    pub name: String,
    pub mode: String,
    pub n: u64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    /// Operations per second over the measured wall time.
    pub rate: f64,
    /// Free-form note (rows per run, errors, ...).
    pub note: String,
}

impl Summary {
    pub fn from_hist(
        name: &str,
        mode: &str,
        h: &Histogram<u64>,
        wall: Duration,
        note: String,
    ) -> Self {
        let ms = |q: f64| h.value_at_quantile(q) as f64 / 1000.0;
        Self {
            name: name.to_owned(),
            mode: mode.to_owned(),
            n: h.len(),
            p50: ms(0.50),
            p95: ms(0.95),
            p99: ms(0.99),
            max: h.max() as f64 / 1000.0,
            rate: h.len() as f64 / wall.as_secs_f64().max(1e-9),
            note,
        }
    }

    pub fn header() -> &'static str {
        "| ID | mode | n | p50 ms | p95 ms | p99 ms | max ms | ops/s | notes |\n|---|---|---:|---:|---:|---:|---:|---:|---|"
    }

    pub fn row(&self) -> String {
        format!(
            "| {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.0} | {} |",
            self.name,
            self.mode,
            self.n,
            self.p50,
            self.p95,
            self.p99,
            self.max,
            self.rate,
            self.note
        )
    }
}
