//! One CLI step: the pinned `sanity` binary (the Studio checkout's
//! `@sanity/cli`, as `cli-smoke` runs it) in the probe's run directory with
//! the recorder's token, bounded by [`TIMEOUT`]. A run that exits 0 records
//! its exit and stages the archive it writes; a failed run records its
//! output normalized (the run directory and the workspace become `<runDir>`
//! and `<workspace>`), and a failed setup run fails the probe. Staged
//! archives reach the fixture tree only once the probe's fixture passed its
//! leak check ([`CliSession::publish`]).

use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::archive;
use crate::oracle::fixture::{ArchiveOutcome, CliRun, Exchange, Outcome, Printed};
use crate::oracle::normalize::Normalizer;
use crate::oracle::probe::{Cli, Phase, Step};
use crate::process::{Exit, interrupt_scope, run_bounded};
use crate::suites::{
    RunContext, RunDirs, cli_env, pinned_sanity_bin, prepare_run_dirs, sanity_command,
};

/// Wall-clock bound of one CLI run: an export or import of the small
/// migration corpus, assets included, takes well under a minute.
const TIMEOUT: Duration = Duration::from_mins(10);

/// Where a probe's CLI runs happen, below the workspace root.
const RUNS: &str = "target/oracle";

/// The pinned CLI, prepared for one probe's runs.
pub(super) struct CliSession {
    bin: Utf8PathBuf,
    /// The run directory: the working directory of every run, where the
    /// archives are written.
    dir: Utf8PathBuf,
    /// Where an archive is extracted before it is kept.
    scratch: Utf8PathBuf,
    /// Where kept archives wait for [`Self::publish`].
    staging: Utf8PathBuf,
    /// This machine's paths a run may print, and their placeholders.
    local: LocalPaths,
    env: Vec<(&'static str, String)>,
}

/// Paths of this machine as placeholders in a run's output: each as given
/// and as resolved (macOS prints `/private/tmp` for `/tmp`), longest first,
/// so the run directory wins over the workspace it is in.
struct LocalPaths(Vec<(String, &'static str)>);

impl LocalPaths {
    fn new(dir: &Utf8Path, workspace: &Utf8Path) -> anyhow::Result<Self> {
        let mut paths = Vec::new();
        for (path, placeholder) in [(dir, "<runDir>"), (workspace, "<workspace>")] {
            let real = path
                .canonicalize_utf8()
                .with_context(|| format!("resolving {path}"))?;
            paths.push((path.to_string(), placeholder));
            paths.push((real.to_string(), placeholder));
        }
        paths.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
        Ok(Self(paths))
    }

    fn replace(&self, text: &str) -> String {
        self.0
            .iter()
            .fold(text.to_owned(), |text, (path, placeholder)| {
                text.replace(path, placeholder)
            })
    }
}

impl CliSession {
    /// A fresh run directory for `probe` below `workspace`, its runs
    /// authenticated with `token` and isolated from the user's CLI config.
    pub(super) fn prepare(workspace: &Utf8Path, token: &str, probe: &str) -> anyhow::Result<Self> {
        let bin = pinned_sanity_bin(&RunContext::new(workspace)?)?;
        let dirs = prepare_run_dirs(workspace.join(RUNS).join(probe))?;
        let env = cli_env(token, &dirs, Vec::new());
        Self::new(bin, &dirs, workspace, env)
    }

    /// `bin` run in `dirs` with `env`; paths below `workspace` shown as placeholders.
    pub(super) fn new(
        bin: Utf8PathBuf,
        dirs: &RunDirs,
        workspace: &Utf8Path,
        env: Vec<(&'static str, String)>,
    ) -> anyhow::Result<Self> {
        let staging = dirs.root.join("kept");
        crate::fs::reset_dir(&staging)?;
        Ok(Self {
            bin,
            scratch: dirs.root.join("extracted"),
            staging,
            local: LocalPaths::new(&dirs.out, workspace)?,
            dir: dirs.out.clone(),
            env,
        })
    }

    /// Runs `cli`: its archive staged when it exits 0, its output recorded
    /// when it does not; an error when a setup run fails.
    pub(super) fn exchange<'a>(
        &self,
        normalizer: &mut Normalizer,
        (step, cli): (&'a Step, &Cli),
    ) -> anyhow::Result<Exchange<'a>> {
        let args = cli
            .sanity
            .iter()
            .map(|arg| normalizer.render(arg))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let shown = format!("sanity {}", cli.sanity.join(" "));
        let (exit, stdout, stderr) = self.run(&args, &shown)?;
        let printed = (exit != Some(0)).then(|| Printed {
            stdout: normalizer.normalize_text(&self.local.replace(&stdout)),
            stderr: normalizer.normalize_text(&self.local.replace(&stderr)),
        });
        if let Some(printed) = printed.as_ref().filter(|_| step.phase == Phase::Setup) {
            anyhow::bail!(
                "`{shown}` exited {}, so the probe's setup is incomplete: {}{}",
                exit.map_or_else(|| "on a signal".to_owned(), |code| code.to_string()),
                printed.stderr,
                printed.stdout
            );
        }
        let archive = match (&cli.keeps, exit) {
            (None, _) => None,
            (Some(archive), Some(0)) => Some(ArchiveOutcome::Kept(
                archive::keep(
                    normalizer,
                    &self.dir.join(&archive.file),
                    &self.scratch,
                    (&self.staging, &archive.into),
                )
                .with_context(|| format!("{shown}: keeping {}", archive.file))?,
            )),
            (Some(archive), _) => Some(ArchiveOutcome::Missing {
                dir: archive.into.clone(),
            }),
        };
        Ok(Exchange {
            request: step,
            response: Outcome::Cli(CliRun {
                exit,
                printed,
                archive,
            }),
        })
    }

    /// Publish this probe's archives and leak-checked manifest together.
    /// On any failed move or manifest write, restore the previous recording.
    pub(super) fn publish(
        &self,
        manifest: &Utf8Path,
        exchanges: &[Exchange<'_>],
        contents: &[u8],
    ) -> anyhow::Result<()> {
        let archives = exchanges
            .iter()
            .filter_map(|exchange| match &exchange.response {
                Outcome::Cli(run) => run.archive.as_ref(),
                Outcome::NotRun(skipped) => skipped.archive.as_ref(),
                Outcome::Http(_) => None,
            });
        archive::publish(&self.staging, manifest, archives, contents)
    }

    /// The exit code (none when a signal ended it), stdout and stderr of
    /// `sanity args`; an error when it outlives [`TIMEOUT`] or on Ctrl-C.
    fn run(&self, args: &[String], shown: &str) -> anyhow::Result<(Option<i32>, String, String)> {
        let log = |name: &str| self.dir.join(format!("sanity.{name}.log"));
        let (stdout_log, stderr_log) = (log("stdout"), log("stderr"));
        let file = |path: &Utf8Path| {
            std::fs::File::create(path).with_context(|| format!("creating {path}"))
        };
        let mut command = sanity_command(&self.bin, &self.dir, &self.env, args);
        command
            .stdout(Stdio::from(file(&stdout_log)?))
            .stderr(Stdio::from(file(&stderr_log)?));
        let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
        let exit = runtime.block_on(async {
            let (_scope, mut interrupt) = interrupt_scope()?;
            run_bounded(command, TIMEOUT, &mut interrupt).await
        })?;
        let code = match exit {
            Exit::Finished(status) => status.code(),
            Exit::TimedOut => anyhow::bail!("`{shown}` took over {TIMEOUT:?}; see {stderr_log}"),
        };
        let read = |path: &Utf8Path| {
            std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
        };
        Ok((code, read(&stdout_log)?, read(&stderr_log)?))
    }
}
