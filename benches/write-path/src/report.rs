//! The report: markdown on stdout, progress on stderr, and the raw files
//! (`--raw-dir`) G1b keeps next to its decision document.

mod minutes;

use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

use crate::check::Parity;
use crate::load::LoadStats;
use crate::measure::{Counters, ProbeReport, Samples, Schedule, Summary};
use crate::path::TailHealth;
use crate::path::sequencer::SequencerHealth;

/// Prints one report line.
#[expect(clippy::print_stdout, reason = "the report is this binary's output")]
pub(crate) fn out(line: &str) {
    println!("{line}");
}

/// Prints progress (not part of the report).
#[expect(clippy::print_stderr, reason = "progress of a long benchmark run")]
pub(crate) fn progress(line: &str) {
    eprintln!("{line}");
}

/// The headline numbers of one load run: every input a gate verdict
/// (`gates.rs`) or a decision rule reads.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Headline {
    pub(crate) offered: f64,
    pub(crate) g5_p50: f64,
    pub(crate) g5_p99: f64,
    /// G5 p99 of the first and the last measured minute (drift, G9).
    pub(crate) g5_first_p99: f64,
    pub(crate) g5_last_p99: f64,
    pub(crate) ack_p99: f64,
    pub(crate) ack_max: f64,
    /// Ack p99 of the first and the last measured minute (G7).
    pub(crate) ack_first_p99: f64,
    pub(crate) ack_last_p99: f64,
    pub(crate) achieved: f64,
    pub(crate) shed: u64,
    /// Seconds from the end of the schedule until the backlog cleared (G7).
    pub(crate) drain_secs: f64,
    /// Sequencer call p99, ms (D*; G9).
    pub(crate) cycle_p99: f64,
    /// Checkpoints completed during the run (G2 needs ≥ 1).
    pub(crate) checkpoints: usize,
    /// WPD §12's f99, ms (`pg_stat_io` WAL fsync mean × 3), if measured.
    pub(crate) f99: Option<f64>,
    /// 409s answered to transactions that committed (G6).
    pub(crate) wrong_409: i64,
}

/// Everything one load run produced.
pub(crate) struct RunReport<'a> {
    pub(crate) title: String,
    pub(crate) offered: f64,
    pub(crate) schedule: Schedule,
    pub(crate) load: LoadStats,
    pub(crate) probe: &'a ProbeReport,
    pub(crate) counters: Counters,
    pub(crate) samples: &'a Samples,
    pub(crate) parity: Option<Parity>,
    pub(crate) tail: &'a TailHealth,
    pub(crate) sequencer: &'a SequencerHealth,
    pub(crate) trips: [(&'static str, u64); 8],
}

impl RunReport<'_> {
    /// The decision-relevant numbers.
    pub(crate) fn headline(&self) -> Headline {
        let g5 = self.probe.g5.summary("g5");
        let ack = self.probe.ack.summary("ack");
        let p99 = |minutes: &[crate::measure::Latency], last: bool| {
            let pick = if last {
                minutes.last()
            } else {
                minutes.first()
            };
            pick.map_or(0.0, |h| h.summary("minute").p99)
        };
        Headline {
            offered: self.offered,
            g5_p50: g5.p50,
            g5_p99: g5.p99,
            g5_first_p99: p99(&self.probe.g5_minutes, false),
            g5_last_p99: p99(&self.probe.g5_minutes, true),
            ack_p99: ack.p99,
            ack_max: ack.max,
            ack_first_p99: p99(&self.probe.ack_minutes, false),
            ack_last_p99: p99(&self.probe.ack_minutes, true),
            achieved: self.probe.ack.len() as f64 / self.schedule.measured.as_secs_f64().max(1e-9),
            shed: self.load.shed,
            drain_secs: self.load.drain.as_secs_f64(),
            cycle_p99: self.probe.cycle.summary("cycle").p99,
            checkpoints: self.samples.checkpoint_marks().len(),
            f99: self.counters.f99_ms(),
            wrong_409: self.parity.map_or(0, |p| p.wrong_409),
        }
    }

    /// Prints the run.
    pub(crate) fn print(&self) -> Result<()> {
        out(&format!("\n### {}\n", self.title));
        let committed = self.probe.ack.len();
        out(&format!(
            "offered {:.0} tx/s; achieved {:.1} tx/s committed in the measured window; scheduled {}, shed {}; generator max lag {:.1} ms; backlog cleared {:.2} s after the schedule ended",
            self.offered,
            self.headline().achieved,
            self.load.scheduled,
            self.load.shed,
            self.load.max_lag.as_secs_f64() * 1000.0,
            self.load.drain.as_secs_f64()
        ));
        out(&format!("\n{}", Summary::HEADER));
        for (name, h) in [
            ("ack (scheduled → response)", &self.probe.ack),
            ("G5 (scheduled → own event, other node)", &self.probe.g5),
            ("G4 (ack → event, other node)", &self.probe.g4),
            ("commit → stamp (D*)", &self.probe.stamp),
            ("sequencer call", &self.probe.cycle),
        ] {
            if h.len() > 0 {
                out(&h.summary(name).row());
            }
        }
        if let (Some(first), Some(last)) =
            (self.probe.g5_minutes.first(), self.probe.g5_minutes.last())
            && self.probe.g5_minutes.len() > 1
        {
            out(&format!(
                "G5 drift: first minute p99 {:.2} ms, last minute p99 {:.2} ms ({} minutes)",
                first.summary("first").p99,
                last.summary("last").p99,
                self.probe.g5_minutes.len()
            ));
        }
        if self.probe.batch.len() > 0 {
            let (p50, p99, max) = self.probe.batch.counts();
            out(&format!(
                "\nsequencer batch size: p50 {p50}, p99 {p99}, max {max}"
            ));
        }
        out(&format!("outcomes: {:?}", self.probe.outcomes));
        out(&format!(
            "unobserved committed transactions (no event on another node): {}",
            self.probe.unobserved
        ));
        let mut trips = String::new();
        for (name, n) in self.trips {
            write!(trips, "{name} {n}, ")?;
        }
        out(&format!(
            "round trips (client side): {}",
            trips.trim_end_matches(", ")
        ));
        for line in self.counters.lines(committed) {
            out(&line);
        }
        let (rows, age) = self.samples.backlog_max();
        out(&format!(
            "pending backlog max {rows} rows, oldest {age:.0} ms; checkpoints at ms {:?}",
            self.samples.checkpoint_marks()
        ));
        let mut waits: Vec<_> = self.samples.waits.iter().collect();
        waits.sort_by(|a, b| b.1.cmp(a.1));
        out(&format!(
            "wait events (10 Hz samples, top 8): {:?}",
            waits.iter().take(8).collect::<Vec<_>>()
        ));
        out(&format!(
            "tailer: {} events, {} gaps; sequencer alerts (pending > 2 s) {}",
            self.tail.events.load(std::sync::atomic::Ordering::Relaxed),
            self.tail.gaps.load(std::sync::atomic::Ordering::Relaxed),
            self.sequencer
                .alerts
                .load(std::sync::atomic::Ordering::Relaxed)
        ));
        let seq_errors = self
            .sequencer
            .errors
            .lock()
            .map_err(|p| anyhow::anyhow!("health poisoned: {p}"))?
            .clone();
        if !seq_errors.is_empty() {
            out(&format!("sequencer errors: {seq_errors:?}"));
        }
        if !self.probe.errors.is_empty() {
            out(&format!("request errors: {:?}", self.probe.errors));
        }
        if !self.probe.batch_errors.is_empty() {
            out(&format!(
                "single-writer batch errors (bisected): {:?}",
                self.probe.batch_errors
            ));
        }
        if let Some(parity) = &self.parity {
            out(&parity.line());
        }
        Ok(())
    }

    /// Writes the 10 Hz series and separate measured-minute CSV into `dir`.
    pub(crate) fn write_raw(&self, dir: &Path, stem: &str) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut csv =
            String::from("ms,pending,pending_age_ms,cluster_wal_bytes,checkpoints,waits\n");
        for s in &self.samples.series {
            writeln!(
                csv,
                "{},{},{:.1},{:.0},{},\"{}\"",
                s.at_ms,
                s.pending,
                s.pending_age_ms,
                s.wal_bytes,
                s.checkpoints,
                s.waits
                    .iter()
                    .map(|(e, n)| format!("{e}={n}"))
                    .collect::<Vec<_>>()
                    .join(";")
            )?;
        }
        std::fs::write(dir.join(format!("{stem}.samples.csv")), csv)?;
        let minutes = minutes::csv(self.schedule, self.probe, &self.samples.series)?;
        std::fs::write(dir.join(format!("{stem}.minutes.csv")), minutes)?;
        Ok(())
    }
}

/// Median and worst of repeated runs (WPD §12.7: report both).
pub(crate) fn print_repeats(title: &str, median: &Headline, worst: &Headline, runs: usize) {
    out(&format!(
        "\n#### {title}: {runs} valid runs (median and worst by G5 p99)\n"
    ));
    out("| run | G5 p50 ms | G5 p99 ms | ack p99 ms | achieved tx/s |\n|---|---:|---:|---:|---:|");
    for (name, h) in [("median", median), ("worst", worst)] {
        out(&format!(
            "| {name} | {:.2} | {:.2} | {:.2} | {:.1} |",
            h.g5_p50, h.g5_p99, h.ack_p99, h.achieved
        ));
    }
}

/// The result of one deterministic check (a fault probe, a §13 claim, a gate).
#[derive(Debug, Clone)]
pub(crate) enum Verdict {
    Pass(String),
    Fail(String),
    /// Not checkable here; the reason (never counted as passed).
    NotRun(String),
}

/// Prints `verdicts` as a table headed `what`; returns how many failed.
pub(crate) fn verdict_table(what: &str, verdicts: &[(&str, Verdict)]) -> usize {
    out(&format!("| {what} | verdict | detail |\n|---|---|---|"));
    for (name, verdict) in verdicts {
        out(&match verdict {
            Verdict::Pass(detail) => format!("| {name} | PASS | {detail} |"),
            Verdict::Fail(detail) => format!("| {name} | **FAIL** | {detail} |"),
            Verdict::NotRun(why) => format!("| {name} | NOT RUN | {why} |"),
        });
    }
    verdicts
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Fail(_)))
        .count()
}
