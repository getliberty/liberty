//! `cargo xtask verify`: runs the verification ladder.

use std::io::Write as _;

use super::affected;
use super::ladder::{Selection, climb, run_info};
use super::selection::{CaseSet, select_stages};
use super::slots;
use super::{ladder, own_suites};
use crate::expectations::Expectations;
use crate::report::{
    RunInfo, Stage, StageReport, SuiteId, bless, reports_dir, slowest, write_coverage,
    write_reports,
};
use crate::schema_snapshot::Build;
use crate::suites::{self, Filter, Jobs, RunContext, Suite};
use crate::tidy::GitRev;
use crate::upstream::SuiteLock;
use crate::workspace;

/// Arguments of `cargo xtask verify`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Run exactly this stage; repeatable.
    #[arg(long = "stage", value_enum, conflicts_with = "up_to")]
    stages: Vec<Stage>,
    /// Run every stage up to this one (default: up to `contract`).
    #[arg(long, value_enum)]
    up_to: Option<Stage>,
    /// Run only this suite, e.g. `unit` or `groq-suite`.
    #[arg(long)]
    suite: Option<String>,
    /// Keep only cases whose id or name contains this text (not for `lint`).
    #[arg(long)]
    filter: Option<String>,
    /// Run only the cases listed in this file, one `suite:local` id per line;
    /// all of one suite, which `--suite` may name.
    #[arg(long, value_name = "FILE", conflicts_with = "filter")]
    cases_from: Option<camino::Utf8PathBuf>,
    /// The revision tidy and `--affected` compare against (default: the
    /// merge-base of `HEAD` with the branch's upstream integration branch,
    /// else `origin/main` or `main`; the run prints which).
    #[arg(long)]
    base: Option<GitRev>,
    /// Keep climbing after a failing stage.
    #[arg(long)]
    keep_going: bool,
    /// Remove the expectations of cases that pass now (never adds one) and
    /// regenerate the store's `schema/current.sql`.
    #[arg(long)]
    bless: bool,
    /// How many cases an in-process suite runs at once (default: one per
    /// available core).
    #[arg(long, short = 'j')]
    jobs: Option<Jobs>,
    #[command(flatten)]
    focus: Focus,
}

/// Automatic selections are mutually exclusive.
#[derive(Debug, clap::Args)]
#[group(multiple = false)]
struct Focus {
    /// Replay unexpected cases from the last report. Lint and unit run whole.
    #[arg(long, conflicts_with_all = ["suite", "stages", "up_to", "filter", "cases_from", "bless"])]
    failed: bool,
    /// Run only what the diff against `--base` reaches: the changed crates and
    /// their dependents, and the suites that exercise them (the agent loop;
    /// the full `verify` is the merge gate).
    #[arg(long, conflicts_with_all = ["suite", "filter", "cases_from"])]
    affected: bool,
}

/// How many of a stage's slowest cases the printed summary names
/// (`timings.json` lists [`crate::report::SLOWEST`]).
const PRINTED_SLOWEST: usize = 5;

pub fn run(args: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    crate::preflight::ensure_no_merge_in_progress(&root)?;
    let _run = crate::lock::take_run_lock(&root)?;
    writeln!(
        std::io::stdout().lock(),
        "{}",
        crate::setup::compile_cache_status(&root)
    )?;
    let expectations_dir = root.join(Expectations::DIR);
    let mut expectations = Expectations::load(&expectations_dir, &suites::ids())?;

    SuiteLock::load(&root)?.check_registered(&suites::ids())?;
    let plan = if args.focus.affected {
        Some(affected::load(&root, args.base.as_ref())?)
    } else {
        None
    };
    let scope = plan.as_ref().and_then(affected::Plan::scope);
    if scope.is_some_and(|scope| scope.files.is_empty()) {
        writeln!(
            std::io::stdout().lock(),
            "nothing changed: nothing to verify"
        )?;
        return Ok(());
    }
    let own = own_suites(args.base.clone(), scope);
    let runners = ladder(&own);
    let selection = if args.focus.failed {
        let dir = reports_dir(&workspace::metadata(&root)?.target_directory);
        super::failed::selection(&dir, &runners)?
    } else {
        select(&args, scope, &runners)?
    };
    let mut ctx = RunContext::new(&root)?;
    if let Some(jobs) = args.jobs {
        ctx.jobs = jobs;
    }
    // Held until this run ends: the per-repository verify budget.
    let slot = slots::take(&root)?;
    let mut reports = climb(&ctx, &runners, &selection, &expectations);
    drop(slot);
    let run = run_info(selection, args.base, reports.len());

    if args.bless {
        for suite in bless(&mut reports, &mut expectations) {
            expectations.save_suite(&expectations_dir, suite.as_str())?;
        }
        snapshot_build(scope, &reports).regenerate(&root)?;
    }
    publish(&root, &run, &reports, &expectations)
}

fn select(
    args: &Args,
    scope: Option<&affected::Scope>,
    runners: &[&dyn Suite],
) -> anyhow::Result<Selection> {
    let cases = args.cases_from.as_deref().map(CaseSet::load).transpose()?;
    let suite = only_suite(args.suite.as_deref(), cases.as_ref(), runners)?;
    Ok(Selection {
        stages: select_stages(&args.stages, args.up_to, suite.as_ref().map(|s| s.1))?,
        suite: suite.map(|s| s.0),
        filter: match &cases {
            Some(cases) => {
                Filter::containing(args.filter.clone()).with_cases(cases.ids.iter().cloned())
            }
            None => Filter::containing(args.filter.clone()),
        },
        cases,
        only: scope.map(affected::Scope::suite_ids),
        keep_going: args.keep_going,
    })
}

/// A passing unit case proves nextest finished compiling. A selected
/// stage alone could have stopped at setup or reported a build failure.
fn snapshot_build(scope: Option<&affected::Scope>, reports: &[StageReport]) -> Build {
    if scope.is_none()
        && reports
            .iter()
            .any(|r| r.stage == Stage::Unit && r.passed > 0)
    {
        Build::Workspace
    } else {
        Build::Store
    }
}

/// Writes the coverage snapshot and the reports of `run`, prints the
/// summary, and fails when a stage failed.
fn publish(
    root: &camino::Utf8Path,
    run: &RunInfo,
    reports: &[StageReport],
    expectations: &Expectations,
) -> anyhow::Result<()> {
    write_coverage(root, reports, expectations)?;
    let dir = reports_dir(&workspace::metadata(root)?.target_directory);
    write_reports(&dir, run, reports)?;
    print_summary(reports, &dir)?;
    let failing = reports.iter().filter(|r| r.is_failure()).count();
    anyhow::ensure!(failing == 0, "{failing} stage(s) failed; details in {dir}/");
    Ok(())
}

/// The one suite a run is limited to (`--suite`, or the suite every
/// `--cases-from` case belongs to), checked against the registered
/// `runners`, with its stage; `None` when the run is not limited.
fn only_suite(
    asked: Option<&str>,
    cases: Option<&CaseSet>,
    runners: &[&dyn Suite],
) -> anyhow::Result<Option<(SuiteId, Stage)>> {
    let id = match cases {
        None => asked,
        Some(cases) => {
            let Some(own) = cases.single_suite() else {
                anyhow::bail!(
                    "{} lists cases of several suites; use one file per suite",
                    cases.path
                )
            };
            if let Some(suite) = asked.filter(|s| *s != own) {
                anyhow::bail!(
                    "{} lists `{own}` cases, but --suite is `{suite}`",
                    cases.path
                );
            }
            Some(own)
        }
    };
    let Some(id) = id else { return Ok(None) };
    let Some(runner) = runners.iter().find(|r| r.id() == id) else {
        let known: Vec<_> = runners.iter().map(|r| r.id()).collect();
        anyhow::bail!("unknown suite `{id}`; known: [{}]", known.join(", "))
    };
    Ok(Some((SuiteId::new(runner.id()), runner.stage())))
}

fn print_summary(reports: &[StageReport], dir: &camino::Utf8Path) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for r in reports {
        writeln!(
            out,
            "{}: {} passed, {} failed ({} expected), {} skipped; {} unexpected, {} unexpected passes, {} flaky",
            r.stage,
            r.passed,
            r.failed,
            r.expected,
            r.skipped,
            r.unexpected.len(),
            r.unexpected_passes.len(),
            r.flaky.len()
        )?;
        let slow: Vec<String> = slowest(&r.timings, PRINTED_SLOWEST)
            .iter()
            .map(|t| format!("{} ({} ms)", t.id, t.micros / 1000))
            .collect();
        if !slow.is_empty() {
            writeln!(out, "  slowest: {} (all: timings.json)", slow.join(", "))?;
        }
        print_cases(&mut out, r, dir)?;
        if r.no_results {
            writeln!(out, "  no results: the selected suites produced no cases")?;
        }
        if !r.ignored.is_empty() {
            writeln!(out, "  {} ignored test(s), not run here", r.ignored.len())?;
        }
        if !r.refused_hosts.is_empty() {
            writeln!(
                out,
                "  refused hosts (fails the stage: the suite tried to reach the real service): {}",
                r.refused_hosts.join(", ")
            )?;
        }
        for id in &r.stale_expectations {
            writeln!(out, "  warning: stale expectation (no such case): {id}")?;
        }
    }
    writeln!(out, "reports: {dir}/")?;
    Ok(())
}

/// The cases of `r` that need a look, one line each.
fn print_cases(
    out: &mut impl std::io::Write,
    r: &StageReport,
    dir: &camino::Utf8Path,
) -> std::io::Result<()> {
    for result in &r.unexpected {
        let summary = result.outcome.summary();
        writeln!(out, "  unexpected: {}: {summary}", result.id)?;
        if let Some(trace) = &result.trace {
            writeln!(out, "    {}", trace.line(dir))?;
        }
    }
    for id in &r.unexpected_passes {
        writeln!(
            out,
            "  unexpected pass: {id} (remove its expectation: --bless)"
        )?;
    }
    for result in &r.upstream_skips {
        let summary = result.outcome.summary();
        writeln!(
            out,
            "  skipped upstream: {}: {summary} (turn its entry into a skip: --bless)",
            result.id
        )?;
    }
    for id in &r.duplicates {
        writeln!(out, "  duplicate id: {id}")?;
    }
    for id in &r.flaky {
        writeln!(out, "  flaky: {id}")?;
    }
    for id in &r.blessed {
        writeln!(out, "  blessed (entry removed or now a skip): {id}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Build, Stage, affected, snapshot_build};
    use crate::expectations::Expectations;
    use crate::report::{CaseId, CaseResult, Outcome, SuiteId, evaluate};

    #[test]
    fn snapshot_reuses_only_a_workspace_build_that_ran_tests() {
        let case = |stage: Stage, outcome| {
            let id = CaseId::new(SuiteId::new(stage.name()), "test");
            evaluate(
                stage,
                &[CaseResult::new(id, "test", outcome)],
                &Expectations::default(),
                &std::collections::BTreeSet::new(),
            )
        };
        assert_eq!(snapshot_build(None, &[]), Build::Store);
        let lint = case(Stage::Lint, Outcome::Pass);
        assert_eq!(snapshot_build(None, &[lint]), Build::Store);
        let failure = case(
            Stage::Unit,
            Outcome::Error {
                message: "build failed".into(),
            },
        );
        assert_eq!(snapshot_build(None, &[failure]), Build::Store);
        let reports = [case(Stage::Unit, Outcome::Pass)];
        let scoped = affected::Scope::default();
        assert_eq!(snapshot_build(Some(&scoped), &reports), Build::Store);
        assert_eq!(snapshot_build(None, &reports), Build::Workspace);
    }
}
