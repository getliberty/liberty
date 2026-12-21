//! Climbs the ladder: runs the selected stages in order and judges each one.

use std::collections::BTreeSet;

use super::checked_run;
use super::selection::CaseSet;
use crate::expectations::Expectations;
use crate::report::{
    CaseId, CaseResult, CaseTiming, Outcome, RunInfo, Stage, StageReport, SuiteId, evaluate,
};
use crate::suites::{Filter, RunContext, Suite};
use crate::tidy::GitRev;

/// What a run covers.
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) stages: Vec<Stage>,
    /// Run only this suite; stages without it are left out.
    pub(super) suite: Option<SuiteId>,
    pub(super) filter: Filter,
    /// `--cases-from`: run only these cases.
    pub(super) cases: Option<CaseSet>,
    /// `--affected`: run only the suites with these ids; stages without one
    /// are left out.
    pub(super) only: Option<BTreeSet<SuiteId>>,
    /// Keep climbing after a failing stage.
    pub(super) keep_going: bool,
}

impl Selection {
    /// Whether the suite `id` is selected: `--suite` and `--affected` allow it.
    fn selects(&self, id: &str) -> bool {
        let id = SuiteId::new(id);
        self.suite.as_ref().is_none_or(|s| *s == id)
            && self.only.as_ref().is_none_or(|only| only.contains(&id))
    }
}

/// Runs the selected stages with `suites` and returns their reports,
/// stopping after the first failing stage unless `keep_going`. A runner that
/// returns an error is reported as the `Error` case `<suite>:runner-error`; a
/// result outside the runner's own suite becomes an `Error`.
pub(super) fn climb(
    ctx: &RunContext,
    suites: &[&dyn Suite],
    selection: &Selection,
    expectations: &Expectations,
) -> Vec<StageReport> {
    let mut reports = Vec::new();
    for &stage in &selection.stages {
        let selected: Vec<&dyn Suite> = suites
            .iter()
            .copied()
            .filter(|r| r.stage() == stage)
            .filter(|r| selection.selects(r.id()))
            .collect();
        if selected.is_empty() {
            if selection.suite.is_none() && selection.only.is_none() {
                reports.push(StageReport::not_wired(stage));
            }
            continue;
        }
        let report = run_stage(stage, ctx, &selected, selection, expectations);
        let stop = report.is_failure() && !selection.keep_going;
        reports.push(report);
        if stop {
            break;
        }
    }
    reports
}

/// Runs `selected` suites for `stage`, filtering both results and timings to
/// the active selection.
fn run_stage(
    stage: Stage,
    ctx: &RunContext,
    selected: &[&dyn Suite],
    selection: &Selection,
    expectations: &Expectations,
) -> StageReport {
    let mut results = Vec::new();
    let mut ignored = Vec::new();
    let mut refused_hosts = BTreeSet::new();
    let mut timings = Vec::new();
    let mut complete = BTreeSet::new();
    for &runner in selected {
        let filter = runner_filter(runner, selection);
        match checked_run(runner, ctx, &filter) {
            Ok(run) => {
                let own = run
                    .results
                    .into_iter()
                    .map(|r| own_suite(runner.id(), r))
                    .filter(|r| is_selected(&filter, r));
                let kept: Vec<CaseResult> = match &selection.cases {
                    Some(cases) if !cases.replay || !filter.is_all() => {
                        listed(runner.id(), cases, own)
                    }
                    _ => own.collect(),
                };
                retain_timings(&mut timings, run.timings, &kept);
                results.extend(kept);
                ignored.extend(run.ignored);
                refused_hosts.extend(run.refused_hosts);
                if filter.is_all() {
                    complete.insert(SuiteId::new(runner.id()));
                }
            }
            Err(error) => results.push(runner_error(runner.id(), &error)),
        }
    }
    let mut report = evaluate(stage, &results, expectations, &complete);
    report.ignored = ignored;
    report.refused_hosts = refused_hosts.into_iter().collect();
    report.timings = timings;
    report
}

fn retain_timings(
    timings: &mut Vec<CaseTiming>,
    run_timings: Vec<CaseTiming>,
    kept: &[CaseResult],
) {
    let ids: BTreeSet<&CaseId> = kept.iter().map(|r| &r.id).collect();
    timings.extend(run_timings.into_iter().filter(|t| ids.contains(&t.id)));
}

/// What `selection` covered, given the `--base` and the number of stage
/// reports. Complete only when every selected stage ran with every suite and
/// case, compared against the default base.
pub(super) fn run_info(selection: Selection, base: Option<GitRev>, reports: usize) -> RunInfo {
    RunInfo {
        complete: selection.suite.is_none()
            && selection.filter.is_all()
            && selection.cases.is_none()
            && selection.only.is_none()
            && base.is_none()
            && reports == selection.stages.len(),
        stages: selection.stages,
        suite: selection.suite,
        filter: selection.filter.describe(),
        replay: selection
            .cases
            .as_ref()
            .filter(|c| c.replay)
            .map(|c| c.ids.clone()),
        cases_from: selection
            .cases
            .filter(|c| !c.replay)
            .map(|cases| cases.path),
        base,
    }
}

/// The filter `runner` gets: the selection's (`--filter` and the exact
/// `--cases-from` ids), or none for a runner that cannot filter.
fn runner_filter(runner: &dyn Suite, selection: &Selection) -> Filter {
    let replay = selection.cases.as_ref().is_some_and(|cases| cases.replay);
    if runner.filterable() && !(replay && runner.id() == super::unit::SUITE) {
        selection.filter.clone()
    } else {
        Filter::all()
    }
}

/// The results of `suite` that `cases` lists, plus an `Error` for each listed
/// case of `suite` the run did not produce (renamed or removed upstream).
fn listed(
    suite: &str,
    cases: &CaseSet,
    results: impl Iterator<Item = CaseResult>,
) -> Vec<CaseResult> {
    let mut missing: BTreeSet<&CaseId> = cases
        .ids
        .iter()
        .filter(|id| id.suite().as_str() == suite)
        .collect();
    // A result of another suite is already an `Error` (`own_suite`): keep it.
    let mut kept: Vec<CaseResult> = results
        .filter(|r| {
            missing.remove(&r.id);
            cases.ids.contains(&r.id) || r.id.suite().as_str() != suite
        })
        .collect();
    kept.extend(missing.into_iter().map(|id| {
        let message = format!(
            "{} lists this case, but the suite has no such case",
            cases.path
        );
        CaseResult::new(id.clone(), "listed case", Outcome::Error { message })
    }));
    kept
}

fn is_selected(filter: &Filter, result: &CaseResult) -> bool {
    filter.selects(&result.id, &result.name)
}

/// `result` if it belongs to `suite`; otherwise the same id as an `Error`.
fn own_suite(suite: &str, mut result: CaseResult) -> CaseResult {
    if result.id.suite().as_str() != suite {
        result.outcome = Outcome::Error {
            message: format!("reported by suite `{suite}`, which may only report its own cases"),
        };
    }
    result
}

fn runner_error(suite: &str, error: &anyhow::Error) -> CaseResult {
    let message = format!("{error:#}");
    CaseResult::new(
        CaseId::runner_error(suite),
        "runner error",
        Outcome::Error { message },
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use camino::Utf8Path;

    use super::{Selection, climb};
    use crate::expectations::{Expectation, Expectations, Expected};
    use crate::report::{CaseId, CaseResult, CaseTiming, Outcome, Stage, SuiteId};
    use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

    /// A runner of suite `broken` in the conformance stage that always errors.
    struct Broken;

    impl Suite for Broken {
        fn id(&self) -> &'static str {
            "broken"
        }

        fn stage(&self) -> Stage {
            Stage::Conformance
        }

        fn discover(&self, _: &RunContext) -> anyhow::Result<Discovery> {
            Ok(Discovery::AtRun)
        }

        fn discover_and_run(
            &self,
            _: &RunContext,
            _: &Filter,
        ) -> anyhow::Result<(Discovery, SuiteRun)> {
            anyhow::bail!("server did not start")
        }
    }

    /// A runner of suite `fixed` in the contract stage that reports `results`.
    struct Fixed(Vec<CaseResult>);

    impl Suite for Fixed {
        fn id(&self) -> &'static str {
            "fixed"
        }

        fn stage(&self) -> Stage {
            Stage::Contract
        }

        fn discover(&self, _: &RunContext) -> anyhow::Result<Discovery> {
            Ok(Discovery::AtRun)
        }

        fn discover_and_run(
            &self,
            _: &RunContext,
            _: &Filter,
        ) -> anyhow::Result<(Discovery, SuiteRun)> {
            Ok((Discovery::AtRun, self.0.clone().into()))
        }
    }

    fn climb_with(
        suites: &[&dyn Suite],
        stages: &[Stage],
        filter: Option<&str>,
        keep_going: bool,
        expectations: &Expectations,
    ) -> Vec<crate::report::StageReport> {
        let selection = Selection {
            stages: stages.to_vec(),
            suite: None,
            filter: Filter::containing(filter.map(str::to_owned)),
            cases: None,
            only: None,
            keep_going,
        };
        let ctx = RunContext::new(Utf8Path::new("/nonexistent")).unwrap();
        climb(&ctx, suites, &selection, expectations)
    }

    fn run(stages: &[Stage], keep_going: bool) -> Vec<crate::report::StageReport> {
        climb_with(
            &[&Broken],
            stages,
            None,
            keep_going,
            &Expectations::default(),
        )
    }

    fn pass(suite: &str, local: &str) -> CaseResult {
        CaseResult::new(
            CaseId::new(SuiteId::new(suite), local),
            local,
            Outcome::Pass,
        )
    }

    #[test]
    fn run_is_complete_only_unfiltered_whole_and_against_the_default_base() {
        let selection = || Selection {
            stages: vec![Stage::Lint, Stage::Unit],
            suite: None,
            filter: Filter::all(),
            cases: None,
            only: None,
            keep_going: false,
        };
        assert!(super::run_info(selection(), None, 2).complete);
        assert!(!super::run_info(selection(), None, 1).complete);
        assert!(!super::run_info(selection(), Some("HEAD~3".parse().unwrap()), 2).complete);
        let filtered = Selection {
            filter: Filter::containing(Some("x".into())),
            ..selection()
        };
        assert!(!super::run_info(filtered, None, 2).complete);
    }

    #[test]
    fn cases_from_selects_listed_cases_and_errors_on_unknown_ones() {
        let cases = super::CaseSet {
            replay: false,
            path: "brief.cases".into(),
            ids: ["fixed:a", "fixed:gone"]
                .iter()
                .map(|id| id.parse().unwrap())
                .collect(),
        };
        let fixed = Fixed(vec![pass("fixed", "a"), pass("fixed", "b")]);
        let selection = Selection {
            stages: vec![Stage::Contract],
            suite: None,
            filter: Filter::all().with_cases(cases.ids.iter().cloned()),
            cases: Some(cases),
            only: None,
            keep_going: false,
        };
        let ctx = RunContext::new(Utf8Path::new("/nonexistent")).unwrap();
        let reports = climb(&ctx, &[&fixed], &selection, &Expectations::default());
        assert_eq!(reports[0].passed, 1);
        assert_eq!(reports[0].unexpected.len(), 1);
        assert_eq!(reports[0].unexpected[0].id.to_string(), "fixed:gone");
        assert!(
            reports[0].coverage.is_empty(),
            "a listed run is not complete"
        );
        assert!(!super::run_info(selection, None, 1).complete);
    }

    #[test]
    fn runner_error_cannot_be_expected_away() {
        let id: CaseId = "broken:runner-error".parse().unwrap();
        let expectation = Expectation {
            status: Expected::Fail,
            reason: "r".into(),
        };
        let listed = Expectations {
            cases: [(id, expectation)].into(),
        };
        let reports = climb_with(&[&Broken], &[Stage::Conformance], None, false, &listed);
        assert!(reports[0].is_failure());
    }

    #[test]
    fn result_of_another_suite_is_an_error() {
        let fixed = Fixed(vec![pass("fixed", "a"), pass("unit", "b")]);
        let reports = climb_with(
            &[&fixed],
            &[Stage::Contract],
            None,
            false,
            &Expectations::default(),
        );
        assert_eq!(reports[0].unexpected.len(), 1);
        assert_eq!(reports[0].unexpected[0].id.to_string(), "unit:b");
        assert!(matches!(
            reports[0].unexpected[0].outcome,
            Outcome::Error { .. }
        ));
    }

    #[test]
    fn filter_that_selects_nothing_fails_the_stage() {
        let fixed = Fixed(vec![pass("fixed", "a")]);
        let reports = climb_with(
            &[&fixed],
            &[Stage::Contract],
            Some("zzz"),
            false,
            &Expectations::default(),
        );
        assert!(reports[0].no_results && reports[0].is_failure());
    }

    #[test]
    fn runner_error_is_an_error_case_that_fails_the_stage() {
        let reports = run(&[Stage::Conformance], false);
        assert_eq!(reports.len(), 1);
        assert!(reports[0].is_failure());
        assert_eq!(
            reports[0].unexpected[0].id.to_string(),
            "broken:runner-error"
        );
        assert!(
            reports[0].unexpected[0]
                .outcome
                .summary()
                .contains("server did not start")
        );
    }

    #[test]
    fn unwired_stage_is_skipped_and_a_failure_stops_the_climb() {
        let stopped = run(&[Stage::Conformance, Stage::Contract], false);
        assert_eq!(stopped.len(), 1);
        let all = run(&[Stage::Conformance, Stage::Contract], true);
        assert_eq!(all.len(), 2);
        assert_eq!((all[1].skipped, all[1].is_failure()), (1, false));
        assert_eq!(all[1].skips[0].id.to_string(), "contract:not-wired");
    }

    /// A runner of suite `timed` in the contract stage that returns results
    /// and timings for every case, ignoring the filter (so `climb` filters).
    struct Timed {
        results: Vec<CaseResult>,
        timings: Vec<CaseTiming>,
    }

    impl Suite for Timed {
        fn id(&self) -> &'static str {
            "timed"
        }

        fn stage(&self) -> Stage {
            Stage::Contract
        }

        fn discover(&self, _: &RunContext) -> anyhow::Result<Discovery> {
            Ok(Discovery::AtRun)
        }

        fn discover_and_run(
            &self,
            _: &RunContext,
            _: &Filter,
        ) -> anyhow::Result<(Discovery, SuiteRun)> {
            let run = SuiteRun {
                results: self.results.clone(),
                timings: self.timings.clone(),
                ..SuiteRun::default()
            };
            Ok((Discovery::AtRun, run))
        }
    }

    #[test]
    fn climb_propagates_timings_and_drops_unselected_cases() {
        let a = CaseId::new(SuiteId::new("timed"), "alpha");
        let b = CaseId::new(SuiteId::new("timed"), "beta");
        let suite = Timed {
            results: vec![pass("timed", "alpha"), pass("timed", "beta")],
            timings: vec![
                CaseTiming::new(a.clone(), Duration::from_millis(3)),
                CaseTiming::new(b.clone(), Duration::from_millis(7)),
            ],
        };
        let all = climb_with(
            &[&suite],
            &[Stage::Contract],
            None,
            false,
            &Expectations::default(),
        );
        assert_eq!(
            all[0].timings,
            vec![
                CaseTiming::new(a.clone(), Duration::from_millis(3)),
                CaseTiming::new(b, Duration::from_millis(7)),
            ]
        );

        let filtered = climb_with(
            &[&suite],
            &[Stage::Contract],
            Some("alpha"),
            false,
            &Expectations::default(),
        );
        assert_eq!(
            filtered[0].timings,
            vec![CaseTiming::new(a.clone(), Duration::from_millis(3))]
        );

        let cases = super::CaseSet {
            replay: false,
            path: "brief.cases".into(),
            ids: [a.clone()].into_iter().collect(),
        };
        let selection = Selection {
            stages: vec![Stage::Contract],
            suite: None,
            filter: Filter::all().with_cases(cases.ids.iter().cloned()),
            cases: Some(cases),
            only: None,
            keep_going: false,
        };
        let ctx = RunContext::new(Utf8Path::new("/nonexistent")).unwrap();
        let listed = climb(&ctx, &[&suite], &selection, &Expectations::default());
        assert_eq!(
            listed[0].timings,
            vec![CaseTiming::new(a, Duration::from_millis(3))]
        );
    }
}
