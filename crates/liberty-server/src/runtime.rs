//! The process's threads, sized from the host's CPUs before anything runs
//! (audit row `server/default-budgets-oversubscribe-hosts`): the operator's
//! thread flags ([`ThreadFlags`]), the CPUs the host gives this process
//! ([`HostCpus`]), and the Tokio runtime built from
//! `liberty_core::ThreadPlan` ([`Threads::runtime`]) instead of
//! `#[tokio::main]`'s defaults (a blocking pool of 512 threads on any
//! host), which runs the command to its [`Exit`]. `serve` logs the plan
//! beside the memory plan ([`Threads::log`]), and `serve` and `import` size
//! the image compute pool for the same CPUs.

use std::io::ErrorKind;
use std::num::NonZeroUsize;
use std::process::{ExitCode, Termination};

use anyhow::Context as _;
use clap::Args;
use liberty_core::{DatabaseLimits, Limits, ThreadOverrides, ThreadPlan};
use tokio::runtime::{Builder, Runtime};

/// Threads the runtime may run; each unset one is sized from the host's
/// CPUs, and `serve` logs the values it uses.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct ThreadFlags {
    /// Threads running async work (connections, requests). Default: one
    /// per CPU the host gives this process.
    #[arg(long = "worker-threads", env = "LIBERTY_WORKER_THREADS", global = true)]
    pub(crate) workers: Option<NonZeroUsize>,
    /// Most threads running blocking work at once (query evaluation, image
    /// work, password checks); more wait for one. Default: the read pool
    /// (`LIBERTY_DB_MAX_CONNECTIONS`) + image jobs (one per CPU) +
    /// password checks + 16.
    #[arg(
        long = "max-blocking-threads",
        env = "LIBERTY_MAX_BLOCKING_THREADS",
        global = true
    )]
    pub(crate) blocking: Option<NonZeroUsize>,
}

impl ThreadFlags {
    /// The thread counts these flags fix.
    pub(crate) fn overrides(&self) -> ThreadOverrides {
        ThreadOverrides {
            workers: self.workers,
            blocking: self.blocking,
        }
    }
}

/// How many CPUs the host gives this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostCpus {
    /// `std::thread::available_parallelism`: the CPUs this process may run
    /// on (its affinity mask), lowered on Linux to its cgroup's CPU quota
    /// (v2 `cpu.max`, v1 `cpu.cfs_quota_us`).
    Known(NonZeroUsize),
    /// Not readable here, and why; the plan assumes
    /// `ThreadPlan::UNKNOWN_HOST_CPUS`.
    Unknown(ErrorKind),
}

impl HostCpus {
    /// Reads the CPUs the host gives this process.
    pub(crate) fn detect() -> Self {
        match std::thread::available_parallelism() {
            Ok(cpus) => Self::Known(cpus),
            Err(error) => Self::Unknown(error.kind()),
        }
    }

    /// The count, when known.
    pub(crate) const fn count(self) -> Option<NonZeroUsize> {
        match self {
            Self::Known(cpus) => Some(cpus),
            Self::Unknown(_) => None,
        }
    }
}

/// The threads this process runs with: the plan, and where the CPU count
/// came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Threads {
    pub(crate) plan: ThreadPlan,
    pub(crate) host: HostCpus,
}

impl Threads {
    /// The plan for `host` under the command's `database` limits (its read
    /// pool) and the defaults, keeping what `flags` set.
    pub(crate) fn for_host(host: HostCpus, database: DatabaseLimits, flags: &ThreadFlags) -> Self {
        let limits = Limits {
            database,
            ..Limits::DEFAULT
        };
        Self {
            plan: ThreadPlan::for_host(host.count(), &limits, flags.overrides()),
            host,
        }
    }

    /// The multi-threaded Tokio runtime of this plan, with its I/O and time
    /// drivers.
    pub(crate) fn runtime(&self) -> std::io::Result<Runtime> {
        Builder::new_multi_thread()
            .enable_all()
            .worker_threads(self.plan.workers.get())
            .max_blocking_threads(self.plan.blocking.get())
            .build()
    }

    /// Runs `command` to its end on this plan's runtime.
    pub(crate) fn block_on(&self, command: impl Future<Output = anyhow::Result<ExitCode>>) -> Exit {
        let ran = self
            .runtime()
            .context("cannot start the Tokio runtime")
            .and_then(|runtime| runtime.block_on(command));
        match ran {
            Ok(code) => Exit::Code(code),
            Err(error) => Exit::Error(error),
        }
    }

    /// Logs the plan once, and a warning when the CPU count is unknown.
    pub(crate) fn log(&self) {
        let plan = &self.plan;
        tracing::info!(
            host = ?self.host,
            planned_cpus = plan.cpus,
            worker_threads = plan.workers,
            max_blocking_threads = plan.blocking,
            encoder_threads = plan.encoder_threads(),
            "thread plan"
        );
        if let HostCpus::Unknown(reason) = self.host {
            tracing::warn!(
                ?reason,
                planned_cpus = plan.cpus,
                "cannot read the CPUs this host gives the server; the thread plan and the image \
                 compute pool assume planned_cpus: set LIBERTY_WORKER_THREADS and \
                 LIBERTY_MAX_BLOCKING_THREADS to size them"
            );
        }
    }
}

/// How the process ends: a command's exit code, or its error reported as
/// `main` reports one.
pub(crate) enum Exit {
    Code(ExitCode),
    Error(anyhow::Error),
}

impl Termination for Exit {
    fn report(self) -> ExitCode {
        match self {
            Self::Code(code) => code,
            Self::Error(error) => anyhow::Result::<()>::Err(error).report(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use liberty_core::{DatabaseLimits, ThreadPlan};

    use super::{HostCpus, ThreadFlags, Threads};

    /// Every system the server is built for knows its CPUs.
    #[test]
    fn the_cpus_are_known_here() {
        assert!(HostCpus::detect().count().is_some());
    }

    /// The runtime runs the plan's workers, and a flag wins over the plan.
    #[test]
    fn the_runtime_has_the_planned_workers() {
        let two = NonZeroUsize::new(2);
        let flags = ThreadFlags {
            workers: two,
            blocking: None,
        };
        let threads = Threads::for_host(
            HostCpus::Known(NonZeroUsize::MIN),
            DatabaseLimits::DEFAULT,
            &flags,
        );
        assert_eq!(Some(threads.plan.workers), two);
        let runtime = threads.runtime().unwrap();
        assert_eq!(runtime.metrics().num_workers(), 2);
        let unknown = Threads::for_host(
            HostCpus::Unknown(std::io::ErrorKind::Unsupported),
            DatabaseLimits::DEFAULT,
            &ThreadFlags {
                workers: None,
                blocking: None,
            },
        );
        assert_eq!(unknown.plan.cpus, ThreadPlan::UNKNOWN_HOST_CPUS);
    }
}
