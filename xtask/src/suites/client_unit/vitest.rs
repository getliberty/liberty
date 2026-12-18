//! Running vitest in a `sanity-io/client` checkout inside the interception
//! harness, shared by `client-unit` (recording) and `client-integration`
//! (the live run): the CLI is run directly, bounded in time, with the
//! harness's Node environment and its output in a log file.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};
use tokio::process::Command;

use crate::intercept::{Proxying, apply_env_with};
use crate::process::{Exit, interrupt_scope, run_bounded};
use crate::report::artifacts_dir;
use crate::workspace;

/// The vitest CLI installed in `checkout` (by `cargo xtask setup`).
fn vitest(checkout: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    let bin = checkout.join("node_modules").join(".bin").join("vitest");
    if bin.is_file() {
        Ok(bin)
    } else {
        bail!("{bin} is missing; run `cargo xtask setup` to install the @sanity/client suites")
    }
}

/// `target/verify/artifacts/<suite>/`: a suite's logs and raw outputs.
pub(in crate::suites) fn artifacts(suite: &str) -> anyhow::Result<Utf8PathBuf> {
    let target = workspace::metadata(&workspace::root()?)?.target_directory;
    let dir = artifacts_dir(&target).join(suite);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {dir}"))?;
    Ok(dir)
}

/// One vitest invocation.
pub(in crate::suites) struct Vitest<'a> {
    pub(in crate::suites) checkout: &'a Utf8Path,
    pub(in crate::suites) args: Vec<String>,
    /// The harness environment plus the suite's own variables.
    pub(in crate::suites) env: Vec<(&'static str, String)>,
    pub(in crate::suites) proxying: Proxying,
    pub(in crate::suites) log: Utf8PathBuf,
    pub(in crate::suites) timeout: Duration,
}

/// How a vitest invocation ended.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::suites) enum Ended {
    /// Exit status 0: every test it ran passed.
    Passed,
    /// A non-zero status: a test failed, or vitest itself did.
    Failed(String),
    TimedOut,
}

impl Vitest<'_> {
    /// Runs vitest to its end (a Ctrl-C is an error), on a runtime of its own.
    pub(in crate::suites) fn run(&self) -> anyhow::Result<Ended> {
        let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
        runtime.block_on(self.run_async())
    }

    /// [`Self::run`] on the caller's runtime (one that also serves Liberty).
    pub(in crate::suites) async fn run_async(&self) -> anyhow::Result<Ended> {
        let (_scope, mut interrupt) = interrupt_scope()?;
        let exit = run_bounded(self.command()?, self.timeout, &mut interrupt).await?;
        Ok(match exit {
            Exit::Finished(status) if status.success() => Ended::Passed,
            Exit::Finished(status) => Ended::Failed(status.to_string()),
            Exit::TimedOut => Ended::TimedOut,
        })
    }

    fn command(&self) -> anyhow::Result<Command> {
        let log = &self.log;
        let file = std::fs::File::create(log).with_context(|| format!("creating {log}"))?;
        let mut command = crate::process::child(vitest(self.checkout)?);
        apply_env_with(command.as_std_mut(), &self.env, self.proxying);
        command
            .current_dir(self.checkout)
            .args(&self.args)
            // No colours in the log.
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                file.try_clone().context("duplicating the log handle")?,
            ))
            .stderr(Stdio::from(file));
        Ok(command)
    }
}
