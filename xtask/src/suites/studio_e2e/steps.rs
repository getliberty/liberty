//! The bounded steps of a Studio e2e session: one child run to completion
//! within a time budget ([`crate::process::run_bounded`]) with its output in
//! a log, and the Node CLIs those steps start.

use std::{process::Stdio, time::Duration};

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};
use tokio::{process::Command, sync::watch};

use crate::process::{Exit, run_bounded};

/// Runs one step that must succeed within `timeout` (see [`run_bounded`]);
/// a failure names the step (`what`) and points at its `log`.
pub(super) async fn run_step(
    command: Command,
    timeout: Duration,
    interrupt: &mut watch::Receiver<bool>,
    what: &str,
    log: &Utf8Path,
) -> anyhow::Result<()> {
    match run_bounded(command, timeout, interrupt).await? {
        Exit::Finished(status) if status.success() => Ok(()),
        Exit::Finished(status) => bail!("{what} failed ({status}); see {log}"),
        Exit::TimedOut => bail!("{what} took over {timeout:?}; see {log}"),
    }
}

/// Sends `command`'s output to `log` (created afresh); it reads no input.
pub(super) fn log_to(command: &mut Command, log: &Utf8Path) -> anyhow::Result<()> {
    let file = std::fs::File::create(log).with_context(|| format!("creating {log}"))?;
    command
        .stdin(Stdio::null())
        .stdout(file.try_clone().context("duplicating the log handle")?)
        .stderr(file);
    Ok(())
}

/// The CLI `name` installed in the package at `package` (run directly, not
/// through pnpm: pnpm detaches scripts into their own process group, so a
/// timeout could not reap them).
pub(super) fn node_bin(package: &Utf8Path, name: &str) -> anyhow::Result<Utf8PathBuf> {
    let bin = package.join("node_modules").join(".bin").join(name);
    if bin.is_file() {
        Ok(bin)
    } else {
        bail!("{bin} is missing; run `cargo xtask setup` to install the Studio e2e suite")
    }
}
