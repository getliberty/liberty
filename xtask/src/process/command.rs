//! Running an external tool (docker, git, npm, psql, typos, the `liberty`
//! binary) to completion, with errors that name the command and its stderr.

use std::ffi::OsStr;
use std::process::{Command, ExitStatus, Output, Stdio};

use anyhow::{Context as _, bail};
use camino::Utf8Path;

/// The external program `program`, for [`output`], [`run`] or [`capture`]:
/// the one place xtask builds a `Command` (git and cargo have their own).
pub(crate) fn tool(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

/// `git` run in `dir`, for [`output`] or [`run`].
pub(crate) fn git(dir: &Utf8Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(dir);
    command
}

/// The variables `cargo run` sets for the binary it runs (the `xtask` that
/// `cargo xtask` starts), by exact name; every `CARGO_PKG_*` is one too.
const SET_BY_CARGO_RUN: &[&str] = &[
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "CARGO_MANIFEST_LINKS",
    "CARGO_CRATE_NAME",
    "CARGO_BIN_NAME",
    "CARGO_PRIMARY_PACKAGE",
    "OUT_DIR",
];

/// Whether `name` is a variable `cargo run` set for this process.
pub(super) fn set_by_cargo_run(name: &str) -> bool {
    name.starts_with("CARGO_PKG_") || SET_BY_CARGO_RUN.contains(&name)
}

/// `cargo` (the one that runs this xtask, else the one on `PATH`) in `dir`,
/// without the variables `cargo run` set for xtask. Build scripts declare
/// some of them with `rerun-if-env-changed` (`ring` reads
/// `CARGO_MANIFEST_DIR` and `CARGO_PKG_NAME` through its own wrapper), and
/// cargo compares those against its own environment: a cargo started from
/// xtask saw `CARGO_PKG_NAME=xtask`, one started from a shell saw none, so
/// each switch rebuilt `ring` and everything above it (rustls, sqlx, store,
/// api, xtask). See docs/performance.md, "Agentic setup".
pub(crate) fn cargo(dir: &Utf8Path) -> Command {
    let program = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(program);
    command.current_dir(dir);
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(set_by_cargo_run) {
            command.env_remove(&name);
        }
    }
    command
}

fn describe(command: &Command) -> String {
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect();
    format!(
        "{} {}",
        command.get_program().to_string_lossy(),
        args.join(" ")
    )
}

/// Runs `command` with its output shown to the user; fails unless it succeeds.
pub(crate) fn run(command: &mut Command) -> anyhow::Result<()> {
    let shown = describe(command);
    let status = run_status(command)?;
    if !status.success() {
        bail!("`{shown}` exited with {status}");
    }
    Ok(())
}

/// Runs `command` with its output shown to the user and returns its exit
/// status, for a tool whose exit code is a verdict to read (cargo-mutants);
/// fails only when it cannot be started.
pub(crate) fn run_status(command: &mut Command) -> anyhow::Result<ExitStatus> {
    let shown = describe(command);
    command
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("starting `{shown}`"))
}

/// Runs `command` with its stdout discarded (stderr stays visible); fails
/// unless it succeeds.
pub(crate) fn run_quiet(command: &mut Command) -> anyhow::Result<()> {
    run(command.stdout(Stdio::null()))
}

/// Runs `command` with `input` on its stdin (never argv, which `ps` shows)
/// and its stdout discarded; fails (with its stderr) unless it succeeds.
pub(crate) fn run_with_stdin(command: &mut Command, input: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let shown = describe(command);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting `{shown}`"))?;
    child
        .stdin
        .take()
        .with_context(|| format!("`{shown}` has no stdin"))?
        .write_all(input.as_bytes())
        .with_context(|| format!("writing to `{shown}`"))?;
    let output = child
        .wait_with_output()
        .with_context(|| format!("waiting for `{shown}`"))?;
    succeeded(&shown, &output)?;
    Ok(())
}

/// Fails unless `output` (of the command shown as `shown`) is a success,
/// naming the exit status and what the command wrote to stderr.
fn succeeded(shown: &str, output: &Output) -> anyhow::Result<()> {
    if !output.status.success() {
        bail!(
            "`{shown}` exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Runs `command` and returns everything it printed and its status, for a
/// tool whose failed exit is a finding to read, not an error (a linter);
/// fails only when it cannot be started.
pub(crate) fn capture(command: &mut Command) -> anyhow::Result<Output> {
    let shown = describe(command);
    command
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("starting `{shown}`"))
}

/// Runs `command` and returns its stdout; fails (with its stderr) unless it
/// succeeds and prints UTF-8.
pub(crate) fn output(command: &mut Command) -> anyhow::Result<String> {
    let shown = describe(command);
    let output = capture(command)?;
    succeeded(&shown, &output)?;
    String::from_utf8(output.stdout).with_context(|| format!("`{shown}` printed non-UTF-8 output"))
}

/// Like [`output`], but an exit with code `nothing_found` and an empty
/// stderr (e.g. 1 for `git grep`) is `Ok(None)`, not an error.
pub(crate) fn output_unless(
    command: &mut Command,
    nothing_found: i32,
) -> anyhow::Result<Option<String>> {
    let shown = describe(command);
    let output = capture(command)?;
    if output.status.code() == Some(nothing_found) && output.stderr.is_empty() {
        return Ok(None);
    }
    succeeded(&shown, &output)?;
    String::from_utf8(output.stdout)
        .map(Some)
        .with_context(|| format!("`{shown}` printed non-UTF-8 output"))
}
