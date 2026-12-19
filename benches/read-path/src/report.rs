//! The markdown report, the machine's idle baseline, and when a report may
//! be saved: only from a quiet machine (spec section 7.4), meaning a
//! 1-minute load average below 1.0 before the import (the machine is idle:
//! nothing of ours runs yet) and foreign CPU below its limit during the timed
//! runs (`bench_support::foreign`; the load average cannot gate those, it counts the
//! benchmark itself). Anything else is printed only, so a ratio measured
//! under load is never recorded as a result.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use storage_spike::stats::Summary;
use time::OffsetDateTime;

use crate::workloads::Workload;
use bench_support::foreign::Foreign;

/// A machine is quiet below this 1-minute load average.
pub(crate) const QUIET_LOAD: f64 = 1.0;

/// The machine's load at one moment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Load {
    Quiet(f64),
    Busy(f64),
    /// `uptime` could not be read or parsed: not quiet.
    Unknown(String),
}

impl Load {
    /// The 1-minute load average from `uptime`.
    pub(crate) fn now() -> Self {
        match read_load() {
            Ok(load) if load < QUIET_LOAD => Self::Quiet(load),
            Ok(load) => Self::Busy(load),
            Err(error) => Self::Unknown(format!("{error:#}")),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Quiet(load) | Self::Busy(load) => format!("{load:.2}"),
            Self::Unknown(why) => format!("unknown ({why})"),
        }
    }
}

fn read_load() -> Result<f64> {
    let output = Command::new("uptime").output().context("running uptime")?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    parse_load(&text).with_context(|| format!("no load average in {text:?}"))
}

/// The first number after `load average(s):` (`16.79 18.45 16.78` on
/// macOS, `0.52, 0.41, 0.38` on Linux).
fn parse_load(uptime: &str) -> Option<f64> {
    let (_, after) = uptime.split_once("load average")?;
    let (_, numbers) = after.split_once(':')?;
    numbers
        .split(|c: char| c.is_whitespace() || c == ',')
        .find(|part| !part.is_empty())?
        .parse()
        .ok()
}

/// A markdown document under construction.
#[derive(Debug, Default)]
pub(crate) struct Report {
    text: String,
}

impl Report {
    fn push(&mut self, line: &str) {
        self.text.push_str(line);
        self.text.push('\n');
    }

    pub(crate) fn title(&mut self, title: &str) {
        self.push(&format!("# {title}\n"));
    }

    pub(crate) fn section(&mut self, title: &str) {
        self.push(&format!("\n## {title}\n"));
    }

    pub(crate) fn line(&mut self, line: &str) {
        self.push(line);
    }

    pub(crate) fn bullets(&mut self, lines: &[String]) {
        for line in lines {
            self.push(&format!("- {line}"));
        }
    }

    /// A timing table in the spike's format.
    pub(crate) fn table(&mut self, rows: &[Summary]) {
        self.push(Summary::header());
        for row in rows {
            self.push(&row.row());
        }
    }

    /// A table with free columns.
    pub(crate) fn grid(&mut self, header: &[&str], rows: &[Vec<String>]) {
        self.push(&format!("| {} |", header.join(" | ")));
        self.push(&format!("|{}|", vec!["---"; header.len()].join("|")));
        for row in rows {
            self.push(&format!("| {} |", row.join(" | ")));
        }
    }

    /// The report with the conditions it was measured under first.
    pub(crate) fn with_conditions(&self, baseline: &Load, during: &Foreign) -> String {
        format!(
            "{}\n_Idle baseline, 1-minute load before the import: {} (quiet: below {QUIET_LOAD:.1}). CPU of other processes during the runs: {}._\n",
            self.text,
            baseline.describe(),
            during.describe()
        )
    }
}

/// The verdict of a single-connection p99 against the workload's budget.
/// Rows through the store plan are marked "store only": they leave out the
/// evaluator and HTTP, so they are not the request's p99.
pub(crate) fn verdict(workload: &Workload, p99_ms: f64, store_only: bool) -> String {
    let text = match workload.target_p99_ms {
        Some(target) if p99_ms < target => format!("met (< {target} ms)"),
        Some(target) => format!("MISSED (>= {target} ms)"),
        None => "no budget".to_owned(),
    };
    if store_only {
        format!("store only: {text}")
    } else {
        text
    }
}

/// What happened to the report.
#[derive(Debug)]
pub(crate) enum Saved {
    To(PathBuf),
    NotSaved(String),
}

/// Writes `text` to `dir/<date>-read-path.md` when the baseline was idle and
/// foreign CPU stayed low during the runs; otherwise says why it did not.
pub(crate) fn save_if_quiet(
    dir: &Path,
    text: &str,
    baseline: &Load,
    during: &Foreign,
) -> Result<Saved> {
    if matches!(baseline, Load::Quiet(_)) && during.quiet() {
        let now = OffsetDateTime::now_utc();
        let path = dir.join(format!(
            "{:04}-{:02}-{:02}-read-path.md",
            now.year(),
            u8::from(now.month()),
            now.day()
        ));
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(Saved::To(path))
    } else {
        Ok(Saved::NotSaved(format!(
            "machine not quiet (idle baseline load {}, need < {QUIET_LOAD:.1}; other processes during the runs: {}): printed only",
            baseline.describe(),
            during.describe()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_load;

    #[test]
    fn reads_the_one_minute_load_of_both_uptime_formats() {
        assert_eq!(
            parse_load("14:32  up 191 days,  1 user, load averages: 16.79 18.45 16.78"),
            Some(16.79)
        );
        assert_eq!(
            parse_load(" 10:00:01 up 3 days, load average: 0.52, 0.41, 0.38"),
            Some(0.52)
        );
        assert_eq!(parse_load("garbage"), None);
    }
}
