//! Running `cargo` subcommands as cases of the own-code suites.

use std::process::Output;

use anyhow::Context as _;
use camino::Utf8Path;

use super::affected::Scope;
use crate::report::{CaseId, CaseResult, Outcome, SuiteId};

/// A case of `suite` named `local`, with no input or crate hint.
pub(super) fn case(suite: &str, local: &str, outcome: Outcome) -> CaseResult {
    CaseResult::new(CaseId::new(SuiteId::new(suite), local), local, outcome)
}

pub(super) fn failure(diff: String) -> Outcome {
    Outcome::Fail {
        expected: None,
        actual: None,
        diff,
    }
}

/// The package selection of a cargo command: `--workspace`, or `-p <crate>`
/// for each crate of `scope`.
pub(super) fn packages(scope: Option<&Scope>) -> Vec<&str> {
    match scope {
        None => vec!["--workspace"],
        Some(scope) => scope
            .crate_names()
            .into_iter()
            .flat_map(|name| ["-p", name])
            .collect(),
    }
}

/// Runs `cargo <args>` in `root`, with the cargo that runs this xtask.
pub(super) fn cargo(root: &Utf8Path, args: &[&str]) -> anyhow::Result<Output> {
    cargo_with_env(root, args, &[])
}

/// [`cargo`] with `env` set for that process only.
pub(super) fn cargo_with_env(
    root: &Utf8Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> anyhow::Result<Output> {
    crate::process::cargo(root)
        .args(args)
        .envs(env.iter().copied())
        .output()
        .with_context(|| format!("running cargo {}", args.join(" ")))
}

/// stderr then stdout, trimmed.
pub(super) fn combined_output(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    format!("{stderr}{stdout}").trim().to_owned()
}

/// One case of `suite` that passes when `cargo <args>` succeeds.
pub(super) fn command_case(
    root: &Utf8Path,
    suite: &str,
    local: &str,
    args: &[&str],
) -> anyhow::Result<CaseResult> {
    let output = cargo(root, args)?;
    let outcome = if output.status.success() {
        Outcome::Pass
    } else {
        failure(combined_output(&output))
    };
    Ok(case(suite, local, outcome))
}
