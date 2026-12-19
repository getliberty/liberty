//! Companion CSV for B10. Keep the 10 Hz samples file and its columns stable.
//! Empty cells mean no measurement, distinct from an observed zero.

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::Result;

use crate::measure::{ProbeReport, Sample, Schedule};

/// One row per measured minute (including a final partial minute for a
/// custom duration). Group 10 Hz samples in one pass, O(samples + minutes).
pub(super) fn csv(schedule: Schedule, probe: &ProbeReport, samples: &[Sample]) -> Result<String> {
    let count = schedule.minutes()?;
    let mut peaks = vec![None; count];
    for sample in samples {
        let at = schedule.start + Duration::from_millis(u64::try_from(sample.at_ms)?);
        if let Some(minute) = schedule.minute(at)? {
            peaks[minute] = peaks[minute].max(Some(sample.pending_dead));
        }
    }
    let mut csv = String::from(
        "minute,pending_dead_max,ack_n,ack_p99_ms,g5_n,g5_p99_ms,cycle_n,cycle_p99_ms\n",
    );
    for (minute, peak) in peaks.into_iter().enumerate() {
        write!(csv, "{},", minute + 1)?;
        if let Some(n) = peak {
            write!(csv, "{n}")?;
        }
        for series in [&probe.ack_minutes, &probe.g5_minutes, &probe.cycle_minutes] {
            if let Some(h) = series.get(minute).filter(|h| h.len() > 0) {
                write!(csv, ",{},{:.3}", h.len(), h.summary("minute").p99)?;
            } else {
                csv.push_str(",0,");
            }
        }
        csv.push('\n');
    }
    Ok(csv)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::measure::Probe;

    fn sample(at_ms: u128, pending_dead: i64) -> Sample {
        Sample {
            at_ms,
            pending_dead,
            pending: 0,
            pending_age_ms: 0.0,
            wal_bytes: 0.0,
            checkpoints: 0,
            waits: vec![],
        }
    }

    #[test]
    fn peaks_and_cycles_share_the_measured_minutes_including_a_partial_last() -> Result<()> {
        let schedule = Schedule {
            start: Instant::now(),
            warmup: Duration::from_secs(1),
            measured: Duration::from_secs(61),
        };
        let probe = Probe::new(2)?;
        probe.begin(schedule)?;
        let at = schedule.start + Duration::from_secs(61);
        probe.stamped(1, 1, 1, Duration::from_millis(1), at)?;
        let samples = [
            sample(999, 300),
            sample(1_000, 10),
            sample(60_999, 40),
            sample(61_000, 0),
            sample(62_000, 500),
        ];
        let report = probe.report()?;
        let csv = csv(schedule, &report, &samples)?;
        assert_eq!(
            csv.lines().skip(1).collect::<Vec<_>>(),
            ["1,40,0,,0,,0,", "2,0,0,,0,,1,1.000"]
        );
        let empty = super::csv(schedule, &report, &[])?;
        assert_eq!(empty.lines().nth(1), Some("1,,0,,0,,0,"));
        Ok(())
    }
}
