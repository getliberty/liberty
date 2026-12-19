//! Whether other work disturbed the timed runs. The 1-minute load average
//! includes the benchmark's own threads, the in-process server and
//! PostgreSQL, so it cannot gate the timed phases: a run would always read
//! busy. Instead the CPU of every process that is neither the benchmark's
//! process tree nor on the ignore list (the Postgres server, and the Docker
//! VM that hosts it on macOS) is sampled once a second, in cores. A run
//! counts only when that stays low (see [`Foreign::quiet`]). Containers
//! inside that VM are invisible here: a benchmark that shares the VM with
//! other containers checks them separately (`write-path`: `docker stats`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Foreign CPU, in cores, averaged over the run, must stay below this.
pub const MAX_AVERAGE_CORES: f64 = 0.5;

/// How often the processes are sampled.
const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// Process names that belong to the benchmark's database: PostgreSQL (when
/// it is a host process) and the Docker VM that runs it. A name matches when
/// it contains one of these, case-insensitively.
pub(crate) const DATABASE_PROCESSES: &[&str] = &[
    "postgres",
    "com.docker",
    "docker desktop",
    "orbstack",
    "vmmem",
    "qemu",
];

/// What the classification needs of one process.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Proc {
    pub(crate) pid: u32,
    pub(crate) parent: Option<u32>,
    pub(crate) name: String,
    /// CPU since the previous sample, in percent of one core.
    pub(crate) cpu_percent: f64,
}

/// The CPU, in cores, of processes outside the benchmark: not `own` or one
/// of its descendants, and not named like an entry of `ignore`.
pub(crate) fn foreign_cores(procs: &[Proc], own: u32, ignore: &[&str]) -> f64 {
    let parents: HashMap<u32, Option<u32>> = procs.iter().map(|p| (p.pid, p.parent)).collect();
    let ours = |pid: u32| {
        let mut seen = HashSet::new();
        let mut at = Some(pid);
        while let Some(current) = at {
            if current == own {
                return true;
            }
            if !seen.insert(current) {
                return false;
            }
            at = parents.get(&current).copied().flatten();
        }
        false
    };
    let ignored = |name: &str| {
        let lower = name.to_lowercase();
        ignore.iter().any(|part| lower.contains(part))
    };
    procs
        .iter()
        .filter(|p| !ours(p.pid) && !ignored(&p.name))
        .map(|p| p.cpu_percent / 100.0)
        .sum()
}

/// The foreign CPU over a run, summarised.
#[derive(Debug, Clone, PartialEq)]
pub struct Foreign {
    samples: usize,
    total: f64,
    max: f64,
    /// The first failure to sample, if any.
    unreadable: Option<String>,
}

impl Foreign {
    fn new() -> Self {
        Self {
            samples: 0,
            total: 0.0,
            max: 0.0,
            unreadable: None,
        }
    }

    fn average(&self) -> f64 {
        if self.samples == 0 {
            0.0
        } else {
            self.total / self.samples as f64
        }
    }

    /// Quiet: at least one sample, all readable, the average under
    /// [`MAX_AVERAGE_CORES`]. A short burst shows in the recorded max.
    pub fn quiet(&self) -> bool {
        self.samples > 0 && self.unreadable.is_none() && self.average() < MAX_AVERAGE_CORES
    }

    pub fn describe(&self) -> String {
        match &self.unreadable {
            Some(why) => format!("unknown ({why})"),
            None => format!(
                "average {:.2} cores, max {:.2}, over {} samples (quiet: average below {MAX_AVERAGE_CORES})",
                self.average(),
                self.max,
                self.samples
            ),
        }
    }

    fn take(&mut self, sample: Result<f64>) {
        match sample {
            Ok(cores) => {
                self.samples += 1;
                self.total += cores;
                self.max = self.max.max(cores);
            }
            Err(error) => {
                self.unreadable.get_or_insert(format!("{error:#}"));
            }
        }
    }
}

/// Refreshes `system` and reads every process.
fn snapshot(system: &mut System) -> Vec<Proc> {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cpu(),
    );
    system
        .processes()
        .iter()
        .map(|(pid, process)| Proc {
            pid: pid.as_u32(),
            parent: process.parent().map(Pid::as_u32),
            name: process.name().to_string_lossy().into_owned(),
            cpu_percent: f64::from(process.cpu_usage()),
        })
        .collect()
}

/// Samples foreign CPU once a second until [`Sampler::finish`].
#[derive(Debug)]
pub struct Sampler {
    stop: Arc<Notify>,
    task: JoinHandle<Foreign>,
}

impl Sampler {
    pub fn start() -> Self {
        let stop = Arc::new(Notify::new());
        let stopped = Arc::clone(&stop);
        let task = tokio::spawn(async move {
            let mut foreign = Foreign::new();
            let mut system = System::new();
            // CPU is a difference between two refreshes: the first one
            // only primes it.
            let primed = sample(system).await;
            system = match primed {
                Ok((system, _)) => system,
                Err(error) => {
                    foreign.take(Err(error));
                    return foreign;
                }
            };
            loop {
                tokio::select! {
                    () = stopped.notified() => break,
                    () = tokio::time::sleep(SAMPLE_EVERY) => {}
                }
                match sample(system).await {
                    Ok((next, cores)) => {
                        system = next;
                        foreign.take(Ok(cores));
                    }
                    Err(error) => {
                        foreign.take(Err(error));
                        break;
                    }
                }
            }
            foreign
        });
        Self { stop, task }
    }

    /// Stops sampling and returns what was seen.
    pub async fn finish(self) -> Result<Foreign> {
        self.stop.notify_one();
        self.task.await.context("the CPU sampler failed")
    }
}

/// One refresh on the blocking pool (it reads every process); the system
/// goes in and comes back so its previous reading is kept.
async fn sample(mut system: System) -> Result<(System, f64)> {
    let own = sysinfo::get_current_pid()
        .map_err(|why| anyhow!("no own process id: {why}"))?
        .as_u32();
    tokio::task::spawn_blocking(move || {
        let procs = snapshot(&mut system);
        let cores = foreign_cores(&procs, own, DATABASE_PROCESSES);
        (system, cores)
    })
    .await
    .context("the process sampling task failed")
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::{DATABASE_PROCESSES, Foreign, Proc, foreign_cores};

    fn proc(pid: u32, parent: Option<u32>, name: &str, cpu_percent: f64) -> Proc {
        Proc {
            pid,
            parent,
            name: name.to_owned(),
            cpu_percent,
        }
    }

    #[test]
    fn only_processes_outside_the_bench_and_its_database_count() {
        let procs = [
            proc(1, None, "launchd", 1.0),
            proc(10, Some(1), "cargo", 150.0),
            proc(11, Some(10), "read-path", 300.0),
            proc(12, Some(11), "uptime", 5.0),
            proc(20, Some(1), "com.docker.virtualization", 400.0),
            proc(21, Some(1), "Postgres", 100.0),
            proc(30, Some(1), "rustc", 80.0),
            proc(31, Some(30), "cc", 20.0),
        ];
        // launchd 1 + cargo 150 (the bench's parent, not its descendant)
        // + rustc 80 + cc 20 = 2.51 cores.
        let foreign = foreign_cores(&procs, 11, DATABASE_PROCESSES);
        assert!((foreign - 2.51).abs() < 1e-9, "{foreign}");
    }

    #[test]
    fn a_parent_cycle_does_not_hang_the_walk() {
        let procs = [proc(2, Some(3), "a", 100.0), proc(3, Some(2), "b", 100.0)];
        assert!((foreign_cores(&procs, 9, &[]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_busy_neighbour_makes_the_run_not_quiet() {
        let mut foreign = Foreign::new();
        assert!(!foreign.quiet(), "no samples is not quiet");
        for cores in [0.05, 0.1, 0.0, 0.2] {
            foreign.take(Ok(cores));
        }
        assert!(foreign.quiet());
        // One burst is not enough to fail the average, but is recorded.
        foreign.take(Ok(1.5));
        assert!(foreign.quiet());
        assert!(
            foreign.describe().contains("max 1.50"),
            "{}",
            foreign.describe()
        );
        for _ in 0..6 {
            foreign.take(Ok(2.0));
        }
        assert!(!foreign.quiet());
    }

    #[test]
    fn an_unreadable_sample_makes_the_run_not_quiet() {
        let mut foreign = Foreign::new();
        foreign.take(Ok(0.0));
        foreign.take(Err(anyhow!("no process list")));
        assert!(!foreign.quiet());
    }
}
