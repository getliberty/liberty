//! Is the machine quiet (WPD §12 condition 1, `bench.toml` `[quiet]`):
//! the 1-minute load and the CPU of containers outside the bench project,
//! before and after a run. During a run, foreign host processes are
//! sampled by `bench_support::foreign` (see `QuietRun`).

use anyhow::{Context, Result, anyhow};
use bench_support::foreign::{self, Foreign};
use tokio::process::Command;

use super::compose::PROJECT;
use super::definition::Quiet;
use super::process::capture;

/// The machine's load right now.
#[derive(Debug, Clone)]
pub(crate) struct Quietness {
    /// 1-minute load average.
    pub(crate) load1: f64,
    /// Summed CPU% of containers outside the bench project.
    pub(crate) foreign_cpu: f64,
    /// Those containers, busiest first.
    pub(crate) foreign: Vec<(String, f64)>,
}

/// Before or after a run (different load thresholds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Before,
    After,
}

/// Whether a run may start or be kept.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Verdict {
    Quiet,
    /// Why not.
    Busy(String),
}

impl Quietness {
    /// Measures the 1-minute load and every container's CPU.
    pub(crate) async fn measure() -> Result<Self> {
        let load1 = load_average().await?;
        let mut cmd = Command::new("docker");
        cmd.args([
            "stats",
            "--no-stream",
            "--format",
            "{{.Name}}\t{{.CPUPerc}}",
        ]);
        let stats = capture(cmd, "docker stats").await?;
        let mut foreign = Vec::new();
        for line in stats.lines().filter(|l| !l.trim().is_empty()) {
            let (name, cpu) = line
                .split_once('\t')
                .ok_or_else(|| anyhow!("docker stats line {line:?}"))?;
            let cpu: f64 = cpu
                .trim()
                .trim_end_matches('%')
                .parse()
                .with_context(|| format!("CPU of {name}: {cpu:?}"))?;
            if !name.starts_with(PROJECT) {
                foreign.push((name.to_owned(), cpu));
            }
        }
        foreign.sort_by(|a, b| b.1.total_cmp(&a.1));
        let foreign_cpu = foreign.iter().map(|(_, c)| c).sum();
        Ok(Self {
            load1,
            foreign_cpu,
            foreign,
        })
    }

    /// The verdict against `quiet` for `phase`.
    pub(crate) fn verdict(&self, quiet: &Quiet, phase: Phase) -> Verdict {
        let max_load = match phase {
            Phase::Before => quiet.max_load_before,
            Phase::After => quiet.max_load_after,
        };
        if self.load1 >= max_load {
            return Verdict::Busy(format!("load {:.2} ≥ {max_load} ({phase:?})", self.load1));
        }
        if self.foreign_cpu >= quiet.max_foreign_cpu_percent {
            return Verdict::Busy(format!(
                "foreign containers use {:.1}% CPU ≥ {}%: {:?}",
                self.foreign_cpu,
                quiet.max_foreign_cpu_percent,
                self.foreign.iter().take(5).collect::<Vec<_>>()
            ));
        }
        Verdict::Quiet
    }

    /// One report line.
    pub(crate) fn line(&self) -> String {
        format!(
            "load1 {:.2}; foreign containers {:.1}% CPU ({} running)",
            self.load1,
            self.foreign_cpu,
            self.foreign.len()
        )
    }
}

/// Fails unless the machine is quiet for `phase`.
pub(crate) async fn require_quiet(quiet: &Quiet, phase: Phase) -> Result<()> {
    let now = Quietness::measure().await?;
    match now.verdict(quiet, phase) {
        Verdict::Quiet => Ok(()),
        Verdict::Busy(why) => {
            anyhow::bail!("refusing to run on a busy machine: {why}; {}", now.line())
        }
    }
}

async fn load_average() -> Result<f64> {
    let text = if cfg!(target_os = "macos") {
        let mut cmd = Command::new("sysctl");
        cmd.args(["-n", "vm.loadavg"]);
        capture(cmd, "sysctl vm.loadavg").await?
    } else {
        tokio::fs::read_to_string("/proc/loadavg")
            .await
            .context("/proc/loadavg")?
    };
    let first = text
        .split_whitespace()
        .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .ok_or_else(|| anyhow!("no load average in {text:?}"))?;
    first
        .parse()
        .with_context(|| format!("load average {first:?}"))
}

/// The quiet gate around one certified run: foreign host processes are
/// sampled during it; at its end the load and foreign containers are
/// measured again. A run that misses either is discarded.
#[derive(Debug)]
pub(crate) struct QuietRun {
    sampler: foreign::Sampler,
}

impl QuietRun {
    /// Starts sampling (call right before the run).
    pub(crate) fn start() -> Self {
        Self {
            sampler: foreign::Sampler::start(),
        }
    }

    /// Stops sampling; the verdict for keeping the run and what was seen.
    pub(crate) async fn finish(self, quiet: &Quiet) -> Result<(Verdict, String)> {
        let during: Foreign = self.sampler.finish().await?;
        let after = Quietness::measure().await?;
        let seen = format!(
            "during: foreign host CPU {}; after: {}",
            during.describe(),
            after.line()
        );
        if !during.quiet() {
            return Ok((
                Verdict::Busy(format!(
                    "foreign host processes during the run: {}",
                    during.describe()
                )),
                seen,
            ));
        }
        Ok((after.verdict(quiet, Phase::After), seen))
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase, Quietness, Verdict};
    use crate::server::definition::Quiet;

    const QUIET: Quiet = Quiet {
        max_load_before: 1.0,
        max_load_after: 1.5,
        max_foreign_cpu_percent: 5.0,
    };

    fn machine(load1: f64, foreign_cpu: f64) -> Quietness {
        Quietness {
            load1,
            foreign_cpu,
            foreign: vec![("other".to_owned(), foreign_cpu)],
        }
    }

    #[test]
    fn a_run_needs_a_quiet_machine_before_and_tolerates_more_after() {
        assert_eq!(
            machine(0.5, 1.0).verdict(&QUIET, Phase::Before),
            Verdict::Quiet
        );
        assert!(matches!(
            machine(1.2, 1.0).verdict(&QUIET, Phase::Before),
            Verdict::Busy(_)
        ));
        assert_eq!(
            machine(1.2, 1.0).verdict(&QUIET, Phase::After),
            Verdict::Quiet
        );
        assert!(matches!(
            machine(1.5, 1.0).verdict(&QUIET, Phase::After),
            Verdict::Busy(_)
        ));
        assert!(matches!(
            machine(0.5, 7.0).verdict(&QUIET, Phase::After),
            Verdict::Busy(_)
        ));
    }
}
