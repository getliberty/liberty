//! One snapshot of the machine's processes, and the one answer to "is this
//! process still the one I recorded?": a pid together with its start time,
//! so a pid the system reused for a later process is never mistaken for it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::Context as _;
use rustix::io::Errno;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A process as recorded at one moment: its pid and its start time (Unix
/// seconds). A later process with the same pid has a later start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ProcessId {
    pub(crate) pid: u32,
    pub(crate) started: u64,
}

/// A live process found in a [`ProcessTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Running {
    /// When it started (Unix seconds), or `None` when the system does not
    /// say (the platform hides it from this user).
    pub(crate) started: Option<u64>,
}

/// The live processes at the moment the table was taken.
pub(crate) struct ProcessTable {
    system: System,
}

impl ProcessTable {
    /// Every live process, with pid, parent and start time.
    pub(crate) fn all() -> Self {
        Self::refreshed(ProcessesToUpdate::All, ProcessRefreshKind::nothing())
    }

    /// Every live process, with its working directory too.
    pub(crate) fn all_with_cwd() -> Self {
        Self::refreshed(
            ProcessesToUpdate::All,
            ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always),
        )
    }

    /// Only process `pid` (cheaper than [`Self::all`] for one question).
    pub(crate) fn one(pid: u32) -> Self {
        Self::refreshed(
            ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
            ProcessRefreshKind::nothing(),
        )
    }

    fn refreshed(which: ProcessesToUpdate<'_>, kind: ProcessRefreshKind) -> Self {
        let mut system = System::new();
        system.refresh_processes_specifics(which, true, kind);
        Self { system }
    }

    /// Process `pid`, when it runs.
    pub(crate) fn find(&self, pid: u32) -> Option<Running> {
        let process = self.system.process(Pid::from_u32(pid))?;
        let started = Some(process.start_time()).filter(|start| *start > 0);
        Some(Running { started })
    }

    /// Process `pid`, when it runs, as the kernel says (`kill(pid, 0)`):
    /// unlike [`Self::find`], a process the table cannot see (another
    /// user's, a hidden `/proc`) still counts. Only its start time comes
    /// from the table, `None` when hidden.
    pub(crate) fn probe(pid: u32) -> anyhow::Result<Option<Running>> {
        let raw = i32::try_from(pid).with_context(|| format!("pid {pid} is out of range"))?;
        let Some(target) = rustix::process::Pid::from_raw(raw) else {
            return Ok(None);
        };
        if !exists(pid, rustix::process::test_kill_process(target))? {
            return Ok(None);
        }
        let started = Self::one(pid).find(pid).and_then(|running| running.started);
        Ok(Some(Running { started }))
    }

    /// Every live descendant of `root`.
    pub(crate) fn descendants(&self, root: u32) -> BTreeSet<ProcessId> {
        let mut found = BTreeSet::new();
        let mut frontier = vec![Pid::from_u32(root)];
        while let Some(parent) = frontier.pop() {
            for (pid, process) in self.system.processes() {
                let id = ProcessId {
                    pid: pid.as_u32(),
                    started: process.start_time(),
                };
                if process.parent() == Some(parent) && found.insert(id) {
                    frontier.push(*pid);
                }
            }
        }
        found
    }

    /// Kills the recorded process `id` (SIGKILL) when it still runs; `false`
    /// when it runs but could not be killed (not ours to kill).
    pub(crate) fn kill(&self, id: ProcessId) -> bool {
        match self.system.process(Pid::from_u32(id.pid)) {
            Some(process) if process.start_time() == id.started => process.kill(),
            _ => true,
        }
    }

    /// Every live process with a readable working directory: pid, name, cwd.
    /// Only a table taken with [`Self::all_with_cwd`] has them.
    pub(crate) fn with_cwd(&self) -> impl Iterator<Item = (u32, String, PathBuf)> + '_ {
        self.system.processes().iter().filter_map(|(pid, process)| {
            let cwd = process.cwd()?.to_owned();
            let name = process.name().to_string_lossy().into_owned();
            Some((pid.as_u32(), name, cwd))
        })
    }
}

/// Whether process `pid` runs, from the answer to `kill(pid, 0)`: a
/// process this user may not signal (EPERM) runs; any other failure than
/// "no such process" is an error.
fn exists(pid: u32, probe: Result<(), Errno>) -> anyhow::Result<bool> {
    match probe {
        Ok(()) | Err(Errno::PERM) => Ok(true),
        Err(Errno::SRCH) => Ok(false),
        Err(error) => Err(error).with_context(|| format!("probing process {pid}")),
    }
}

#[cfg(test)]
mod tests {
    use rustix::io::Errno;

    use super::{ProcessId, ProcessTable, exists};

    /// A pid recorded with another start time names another process: it
    /// is left alone.
    #[test]
    fn kill_spares_a_pid_with_another_start_time() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = ProcessTable::one(pid).find(pid).unwrap().started.unwrap();
        let other = ProcessId {
            pid,
            started: started + 1,
        };
        assert!(ProcessTable::one(pid).kill(other));
        assert_eq!(
            child.try_wait().unwrap(),
            None,
            "a different process was killed"
        );
        assert!(ProcessTable::one(pid).kill(ProcessId { pid, started }));
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn an_exited_process_is_not_found() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(ProcessTable::one(pid).find(pid), None);
    }

    /// The kernel decides whether a pid runs: a process this user may not
    /// signal (EPERM) runs, even when the process table cannot see it.
    #[test]
    fn a_process_that_refuses_the_probe_exists() {
        assert!(exists(7, Ok(())).unwrap());
        assert!(exists(7, Err(Errno::PERM)).unwrap());
        assert!(!exists(7, Err(Errno::SRCH)).unwrap());
        let error = exists(7, Err(Errno::INVAL)).unwrap_err();
        assert!(format!("{error:#}").contains("process 7"), "{error:#}");
    }

    #[test]
    fn a_probe_finds_this_process_and_not_an_exited_one() {
        let me = std::process::id();
        assert!(ProcessTable::probe(me).unwrap().is_some());
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(ProcessTable::probe(pid).unwrap(), None);
    }

    #[test]
    fn a_child_is_a_descendant() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let found = ProcessTable::all().descendants(std::process::id());
        let pid = child.id();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.iter().any(|id| id.pid == pid), "{found:?}");
    }
}
