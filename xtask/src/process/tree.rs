//! Running a child process tree that must never outlive its time budget or a
//! Ctrl-C.
//!
//! The child leads a new process group. Some children do not stay in it:
//! Playwright (the hardest case, which this was built for) starts its
//! browsers and its `webServer` (the Studio on port 3339) *detached*, each in
//! a process group of its own, and only stops them in its own exit handlers.
//! So when the child ends, times out or the user interrupts, this:
//! 1. records every descendant of the child (by parent pid, with its start
//!    time, so a reused pid is never mistaken for one of ours);
//! 2. sends SIGTERM to the child's group and waits up to [`GRACE`], which lets
//!    Playwright run its own teardown;
//! 3. sends SIGKILL to the group and to every recorded descendant still alive.
//!
//! What can still survive: a process started *after* step 1, and the detached
//! processes of a child that already exited on its own (they are re-parented
//! to init before they can be recorded; Playwright stops them in its exit
//! handlers then). Should a survivor be the Studio, the next run refuses to
//! start while port 3339 is taken.

use std::{collections::BTreeSet, process::ExitStatus, time::Duration};

use anyhow::Context as _;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::{process::Command, sync::watch};

use super::interrupt::interrupted;
use super::table::ProcessTable;

/// Time between asking the process group to stop and killing it: long enough
/// for Playwright to close its browsers and web server itself.
const GRACE: Duration = Duration::from_secs(30);

/// The program `program` as a child for [`run_bounded`] or [`spawn_group`]:
/// the one place xtask builds an async `Command`.
pub(crate) fn child(program: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(program)
}

/// How a bounded child ended.
#[derive(Debug)]
pub(crate) enum Exit {
    Finished(ExitStatus),
    TimedOut,
}

/// Runs `command` in a new process group for at most `timeout`, then stops
/// the group and every descendant (see the module docs). A Ctrl-C is an error.
pub(crate) async fn run_bounded(
    command: Command,
    timeout: Duration,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<Exit> {
    let program = command.as_std().get_program().display().to_string();
    let mut child = spawn_group(command)?;
    let exit = tokio::select! {
        status = child.wait() => Some(status.map(Exit::Finished)),
        () = tokio::time::sleep(timeout) => Some(Ok(Exit::TimedOut)),
        () = interrupted(interrupt) => None,
    };
    terminate_tree(child.as_mut())
        .await
        .with_context(|| format!("stopping {program} and its descendants"))?;
    exit.context("interrupted by Ctrl-C")?
        .context("waiting for the child")
}

/// Starts `command` as the leader of a new process group, killed when the
/// returned handle is dropped. Stop it with [`terminate_tree`].
pub(crate) fn spawn_group(command: Command) -> anyhow::Result<Box<dyn ChildWrapper>> {
    let program = command.as_std().get_program().display().to_string();
    let mut wrapped = CommandWrap::from(command);
    #[cfg(unix)]
    wrapped.wrap(ProcessGroup::leader());
    wrapped.wrap(KillOnDrop);
    wrapped
        .spawn()
        .with_context(|| format!("starting {program}"))
}

/// Stops the child's process group and every descendant recorded before. A
/// child that already exited and was reaped has no pid left and nothing to
/// record (Playwright stopped its own processes on the way out).
pub(crate) async fn terminate_tree(child: &mut dyn ChildWrapper) -> anyhow::Result<()> {
    let recorded = child
        .id()
        .map_or_else(BTreeSet::new, |pid| ProcessTable::all().descendants(pid));
    terminate_group(child).await?;
    let table = ProcessTable::all();
    let survivors: Vec<String> = recorded
        .into_iter()
        .filter(|id| !table.kill(*id))
        .map(|id| id.pid.to_string())
        .collect();
    anyhow::ensure!(
        survivors.is_empty(),
        "could not kill descendant process(es) {}",
        survivors.join(", ")
    );
    Ok(())
}

/// `result` of signalling a process group, where a group that no longer
/// exists (`ESRCH`) is the goal state rather than an error.
#[cfg(unix)]
fn gone_is_fine(result: std::io::Result<()>) -> anyhow::Result<()> {
    /// POSIX `ESRCH`: no such process (group).
    const ESRCH: i32 = 3;
    match result {
        Err(error) if error.raw_os_error() != Some(ESRCH) => {
            Err(error).context("signalling the process group")
        }
        _ => Ok(()),
    }
}

/// Asks the child's process group to stop (SIGTERM), then kills it (SIGKILL)
/// after [`GRACE`], or at once when the leader is gone.
#[cfg(unix)]
async fn terminate_group(child: &mut dyn ChildWrapper) -> anyhow::Result<()> {
    /// POSIX `SIGTERM`.
    const SIGTERM: i32 = 15;
    gone_is_fine(child.signal(SIGTERM))?;
    tokio::select! {
        // The leader exited (or was already reaped): kill what is left below.
        status = child.wait() => {
            status.context("waiting for the process group")?;
        }
        // The grace period is over: kill the group.
        () = tokio::time::sleep(GRACE) => {}
    }
    gone_is_fine(child.start_kill())
}

#[cfg(not(unix))]
async fn terminate_group(child: &mut dyn ChildWrapper) -> anyhow::Result<()> {
    Box::into_pin(child.kill())
        .await
        .context("killing the child")
}
