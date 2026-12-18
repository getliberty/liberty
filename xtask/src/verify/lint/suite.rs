//! The `lint` suite itself: which steps run, in full or under
//! `verify --affected`, and the tidy and typos cases.

use std::io::Write as _;
use std::time::Instant;

use camino::Utf8Path;

use super::clippy::clippy_case;
use super::shear::shear_case;
use crate::process;
use crate::report::{CaseResult, CaseTiming, Outcome, Stage};
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};
use crate::tidy::{self, GitRev};
use crate::verify::affected::Scope;
use crate::verify::cargo_step::{case, combined_output, command_case, failure, packages};

/// The suite id and the prefix of its case ids.
pub(in crate::verify) const SUITE: &str = "lint";

pub(in crate::verify) struct Lint {
    /// The revision tidy compares the expectations against (`--base`).
    pub(in crate::verify) base: Option<GitRev>,
    /// `verify --affected`: lint only these crates and files.
    pub(in crate::verify) scope: Option<Scope>,
}

impl Suite for Lint {
    fn id(&self) -> &'static str {
        SUITE
    }

    fn stage(&self) -> Stage {
        Stage::Lint
    }

    /// Lint always runs whole: a filter must not drop a gate.
    fn filterable(&self) -> bool {
        false
    }

    /// One case per step, known once the steps run.
    fn discover(&self, _ctx: &RunContext) -> anyhow::Result<Discovery> {
        Ok(Discovery::AtRun)
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        _filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let root = &ctx.workspace_root;
        let scope = self.scope.as_ref();
        let mut recorded = Recorded::default();
        if scope.is_none_or(|s| !s.crates.is_empty()) {
            let mut fmt = vec!["fmt", "--check"];
            if let Some(scope) = scope {
                fmt.extend(
                    scope
                        .crate_names()
                        .into_iter()
                        .flat_map(|name| ["-p", name]),
                );
            }
            recorded.command(root, "fmt", &fmt);
            recorded.step("clippy", || clippy_case(root, scope));
            // The whole workspace (about a second): an unused workspace
            // dependency is a finding of no single crate.
            recorded.step("shear", || shear_case(root));
        }
        let base = self.base.as_ref();
        recorded.step("tidy", || tidy_case(root, base, scope));
        let doc_crates = scope.map(Scope::doc_crates);
        if doc_crates.as_ref().is_none_or(|crates| !crates.is_empty()) {
            let mut doctest = vec!["test", "--doc"];
            match &doc_crates {
                None => doctest.extend(packages(None)),
                Some(crates) => doctest.extend(crates.iter().flat_map(|name| ["-p", *name])),
            }
            recorded.command(root, "doctest", &doctest);
        }
        if scope.is_none() {
            recorded.command(root, "deny", &["deny", "--log-level", "error", "check"]);
        }
        let files = scope.map(|s| existing(root, &s.files));
        if files.as_ref().is_none_or(|files| !files.is_empty()) {
            recorded.step("typos", || typos_case(root, files.as_deref()));
        }
        let run = SuiteRun {
            results: recorded.results,
            timings: recorded.timings,
            ..SuiteRun::default()
        };
        Ok((self.discover(ctx)?, run))
    }
}

/// Accumulates lint step results alongside their wall-clock durations.
#[derive(Default)]
struct Recorded {
    results: Vec<CaseResult>,
    timings: Vec<CaseTiming>,
}

impl Recorded {
    /// Runs one lint step, timing both normal results and setup/exec errors.
    fn step(&mut self, local: &str, run: impl FnOnce() -> anyhow::Result<CaseResult>) {
        let started = Instant::now();
        let result = run().unwrap_or_else(|e| errored(local, &e));
        let elapsed = started.elapsed();
        self.timings
            .push(CaseTiming::new(result.id.clone(), elapsed));
        self.results.push(result);
    }

    fn command(&mut self, root: &Utf8Path, local: &str, args: &[&str]) {
        self.step(local, || command_case(root, SUITE, local, args));
    }
}

/// The `Error` case of a step that could not run.
fn errored(local: &str, error: &anyhow::Error) -> CaseResult {
    let message = format!("{error:#}");
    case(SUITE, local, Outcome::Error { message })
}

/// `files` (relative to `root`) that still exist: a deleted file has nothing
/// left to check.
fn existing(root: &Utf8Path, files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|file| root.join(file).is_file())
        .cloned()
        .collect()
}

/// The arguments of `typos` over the tree, or over `files` only. Named
/// files get `--force-exclude`: typos checks a path it is given even when
/// `.typos.toml` excludes it, which would make a scoped run stricter than
/// the full one.
fn typos_args(files: Option<&[String]>) -> Vec<&str> {
    let mut args = vec!["--format", "brief"];
    if let Some(files) = files {
        args.push("--force-exclude");
        args.extend(files.iter().map(String::as_str));
    }
    args
}

/// Passes when `typos` finds no misspelling (config: `.typos.toml`) in the
/// tree, or in `files` only.
fn typos_case(root: &Utf8Path, files: Option<&[String]>) -> anyhow::Result<CaseResult> {
    let typos = crate::setup::find_tool(crate::setup::TYPOS)?;
    let output = process::capture(
        process::tool(&typos)
            .args(typos_args(files))
            .current_dir(root),
    )?;
    let outcome = if output.status.success() {
        Outcome::Pass
    } else {
        failure(combined_output(&output))
    };
    Ok(case(SUITE, "typos", outcome))
}

/// Passes when tidy finds no errors (in the whole tree, or with a scope in
/// its changed files); its warnings go to stderr.
fn tidy_case(
    root: &Utf8Path,
    base: Option<&GitRev>,
    scope: Option<&Scope>,
) -> anyhow::Result<CaseResult> {
    let findings = match scope {
        Some(scope) if !scope.full_tidy => tidy::check_changed(root, base, &scope.files)?,
        _ => tidy::check(root, base)?,
    };
    let (errors, warnings): (Vec<_>, Vec<_>) =
        findings.into_iter().partition(tidy::Finding::is_error);
    let mut stderr = std::io::stderr().lock();
    for warning in &warnings {
        writeln!(stderr, "{warning}")?;
    }
    let outcome = if errors.is_empty() {
        Outcome::Pass
    } else {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        failure(lines.join("\n"))
    };
    Ok(case(SUITE, "tidy", outcome))
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{Recorded, SUITE, case, tidy_case};
    use crate::report::Outcome;

    #[test]
    fn tidy_that_cannot_run_is_an_error_case_not_an_abort() {
        let error = tidy_case(Utf8Path::new("/nonexistent/workspace"), None, None).unwrap_err();
        let result = super::errored("tidy", &error);
        assert_eq!(result.id.to_string(), "lint:tidy");
        assert!(matches!(result.outcome, Outcome::Error { .. }));
    }

    #[test]
    fn recorded_steps_capture_timings_for_passing_and_errored_steps() {
        let mut recorded = Recorded::default();
        recorded.step("fmt", || Ok(case(SUITE, "fmt", Outcome::Pass)));
        recorded.step("tidy", || {
            tidy_case(Utf8Path::new("/nonexistent/workspace"), None, None)
        });
        assert_eq!(recorded.results.len(), 2);
        assert_eq!(recorded.timings.len(), 2);
        assert_eq!(recorded.results[0].id.to_string(), "lint:fmt");
        assert_eq!(recorded.timings[0].id, recorded.results[0].id);
        assert!(matches!(recorded.results[0].outcome, Outcome::Pass));
        assert_eq!(recorded.results[1].id.to_string(), "lint:tidy");
        assert_eq!(recorded.timings[1].id, recorded.results[1].id);
        assert!(matches!(recorded.results[1].outcome, Outcome::Error { .. }));
    }

    #[test]
    fn typos_honours_its_excludes_for_named_files() {
        assert_eq!(super::typos_args(None), ["--format", "brief"]);
        let files = vec!["crates/a/tests/fixtures/x.txt".to_owned()];
        let args = super::typos_args(Some(&files));
        assert!(args.contains(&"--force-exclude"), "{args:?}");
        assert_eq!(args.last(), Some(&"crates/a/tests/fixtures/x.txt"));
    }
}
