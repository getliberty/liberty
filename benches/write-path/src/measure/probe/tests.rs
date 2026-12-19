//! Boundary cases for B10. Use synthetic instants so no test sleeps a minute.

use std::time::{Duration, Instant};

use super::{Probe, Schedule};
use crate::path::CommitOutcome;

#[test]
fn warmup_and_drain_do_not_measure_sequencer_calls() -> anyhow::Result<()> {
    let before = Instant::now();
    let tick = Duration::from_micros(1);
    let measured = Duration::from_secs(120);
    let probe = Probe::new(2)?;
    let schedule = Schedule {
        start: before,
        warmup: tick,
        measured,
    };
    assert!(probe.start("early", 1, 0, before).is_err());
    probe.begin(schedule)?;
    assert!(probe.begin(schedule).is_err());
    for at in [
        before,
        before + tick,
        before + measured,
        before + schedule.total(),
    ] {
        probe.stamped(1, 1, 1, tick, at)?;
    }
    let report = probe.report()?;
    assert_eq!(report.cycle.len(), 2);
    assert_eq!(report.batch.len(), 2);
    assert_eq!(report.cycle_minutes.len(), 2);
    Ok(())
}

#[test]
fn setup_delay_cannot_shift_a_sample_into_an_extra_minute() -> anyhow::Result<()> {
    let setup = Instant::now();
    let warmup = Duration::from_secs(120);
    let probe = Probe::new(2)?;
    let before = setup + Duration::from_millis(350);
    let tick = Duration::from_micros(1);
    let start = before + tick;
    let before_first = before + warmup;
    let minute = Duration::from_secs(60);
    let before_second = before_first + minute;
    probe.begin(Schedule {
        start,
        warmup,
        measured: minute * 2,
    })?;
    let samples = [
        before_first,
        before_first + tick,
        before_second,
        before_second + tick,
        before_second + minute,
    ];
    for (i, at) in samples.into_iter().enumerate() {
        let id = i.to_string();
        probe.start(&id, 1, 0, at)?;
        probe.acked(&id, &CommitOutcome::Committed { seq: None }, at + tick)?;
        probe.observed(&id, 1, 1, at + tick * 2)?;
    }
    let report = probe.report()?;
    for minutes in [&report.ack_minutes, &report.g5_minutes] {
        assert_eq!(minutes.len(), 2);
        assert_eq!(minutes[0].len(), 2);
        assert_eq!(minutes[1].len(), 2);
    }
    Ok(())
}
