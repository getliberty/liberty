//! Judging one stage's results against the expectations (strict: an
//! expectation that no longer holds fails the stage, as an unexpected pass).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{CaseId, CaseResult, CaseTiming, Outcome, Stage, SuiteId};
use crate::expectations::{Expectations, Expected, is_upstream_skip};

/// One stage's results judged against the expectations.
#[derive(Clone, Debug, Serialize)]
pub struct StageReport {
    pub stage: Stage,
    /// `Pass` and `Flaky` outcomes.
    pub passed: usize,
    /// `Fail`, `Error` and `Timeout` outcomes, expected or not.
    pub failed: usize,
    pub skipped: usize,
    /// Non-passing cases whose outcome their expectation lists.
    pub expected: usize,
    /// Cases that passed only on a retry.
    pub flaky: Vec<CaseId>,
    /// Non-passing cases not expected to end that way.
    pub unexpected: Vec<CaseResult>,
    /// Listed cases that pass now: remove their entries (`--bless`).
    pub unexpected_passes: Vec<CaseId>,
    /// Cases listed `fail` or `flaky` that their upstream suite now skips
    /// at run time: `--bless` turns each entry into a `skip` with the run's
    /// reason. They fail the stage until then.
    pub upstream_skips: Vec<CaseResult>,
    /// Entries `--bless` removed or turned into upstream skips in this run.
    pub blessed: Vec<CaseId>,
    /// Ids reported more than once.
    pub duplicates: Vec<CaseId>,
    /// Listed cases a complete run of their suite no longer produced (a warning).
    pub stale_expectations: Vec<CaseId>,
    /// The stage is wired, but its selected suites produced no results.
    pub no_results: bool,
    /// Tests the suite did not run by design (`#[ignore = "requires: ..."]`).
    pub ignored: Vec<String>,
    /// Real-service hosts the interception harness refused (fail-closed):
    /// what the suite reached for that Liberty does not serve yet.
    pub refused_hosts: Vec<String>,
    /// Every `Fail`, `Error` and `Timeout` result.
    pub failures: Vec<CaseResult>,
    /// Every `Skip` result.
    pub skips: Vec<CaseResult>,
    /// Outcome counts per suite that ran unfiltered (for coverage snapshots).
    pub coverage: BTreeMap<SuiteId, SuiteCounts>,
    /// How long each timed case ran; written to `timings.json`, never into
    /// the stage report (wall-clock time differs between identical runs).
    #[serde(skip)]
    pub timings: Vec<CaseTiming>,
}

/// One suite's outcome counts in a stage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SuiteCounts {
    pub pass: usize,
    /// `Fail`, `Error` and `Timeout`.
    pub fail: usize,
    pub skip: usize,
}

impl SuiteCounts {
    pub fn total(&self) -> usize {
        self.pass + self.fail + self.skip
    }
}

impl StageReport {
    fn empty(stage: Stage) -> Self {
        Self {
            stage,
            passed: 0,
            failed: 0,
            skipped: 0,
            expected: 0,
            flaky: Vec::new(),
            unexpected: Vec::new(),
            unexpected_passes: Vec::new(),
            upstream_skips: Vec::new(),
            blessed: Vec::new(),
            duplicates: Vec::new(),
            stale_expectations: Vec::new(),
            no_results: false,
            ignored: Vec::new(),
            refused_hosts: Vec::new(),
            failures: Vec::new(),
            skips: Vec::new(),
            coverage: BTreeMap::new(),
            timings: Vec::new(),
        }
    }

    /// The report of a stage nothing runs yet: its one `<stage>:not-wired` skip.
    pub fn not_wired(stage: Stage) -> Self {
        let reason = "no suite runs in this stage yet".to_owned();
        let id = CaseId::not_wired(&stage.name());
        Self {
            skipped: 1,
            skips: vec![CaseResult::new(id, "not wired", Outcome::Skip { reason })],
            ..Self::empty(stage)
        }
    }

    /// A stage fails on unexpected outcomes, unexpected passes, listed
    /// failures the upstream suite now skips (until blessed), duplicate ids,
    /// when it is wired but produced no results, or when a suite tried to
    /// reach a host of the real service (the harness refused it, so what the
    /// suite measured is no longer Liberty alone).
    pub fn is_failure(&self) -> bool {
        !self.unexpected.is_empty()
            || !self.unexpected_passes.is_empty()
            || !self.upstream_skips.is_empty()
            || !self.duplicates.is_empty()
            || self.no_results
            || !self.refused_hosts.is_empty()
    }
}

impl StageReport {
    /// Files `result` by its expectation's status `listed`, if any.
    fn judge(&mut self, result: &CaseResult, listed: Option<Expected>) {
        let outcome = &result.outcome;
        match listed {
            Some(listed) if listed.matches(outcome) => {
                if !outcome.is_pass() {
                    self.expected += 1;
                }
            }
            Some(_) if outcome.is_pass() => self.unexpected_passes.push(result.id.clone()),
            Some(Expected::Fail | Expected::Flaky) if matches!(outcome, Outcome::Skip { reason } if is_upstream_skip(reason)) =>
            {
                self.upstream_skips.push(result.clone());
            }
            None if outcome.is_pass() => {}
            Some(_) | None => self.unexpected.push(result.clone()),
        }
    }
}

/// Judges `results` of `stage` against `expectations`. `complete` names the
/// suites that ran unfiltered: their listed cases must all appear.
pub fn evaluate(
    stage: Stage,
    results: &[CaseResult],
    expectations: &Expectations,
    complete: &BTreeSet<SuiteId>,
) -> StageReport {
    let mut report = StageReport::empty(stage);
    report.no_results = results.is_empty();
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for result in results {
        if !seen.insert(&result.id) {
            duplicates.insert(result.id.clone());
        }
        let outcome = &result.outcome;
        if complete.contains(result.id.suite()) {
            let counts = report
                .coverage
                .entry(result.id.suite().clone())
                .or_default();
            match outcome {
                // A flaky pass is a pass; the stage report lists it as flaky.
                Outcome::Pass | Outcome::Flaky => counts.pass += 1,
                Outcome::Fail { .. } | Outcome::Error { .. } | Outcome::Timeout { .. } => {
                    counts.fail += 1;
                }
                Outcome::Skip { .. } => counts.skip += 1,
            }
        }
        match outcome {
            Outcome::Pass | Outcome::Flaky => report.passed += 1,
            Outcome::Fail { .. } | Outcome::Error { .. } | Outcome::Timeout { .. } => {
                report.failed += 1;
                report.failures.push(result.clone());
            }
            Outcome::Skip { .. } => {
                report.skipped += 1;
                report.skips.push(result.clone());
            }
        }
        if matches!(outcome, Outcome::Flaky) {
            report.flaky.push(result.id.clone());
        }
        report.judge(
            result,
            expectations
                .cases
                .get(&result.id)
                .map(|listed| listed.status),
        );
    }
    report.duplicates = duplicates.into_iter().collect();
    report.stale_expectations = expectations
        .cases
        .keys()
        .filter(|id| complete.contains(id.suite()) && !seen.contains(id))
        .cloned()
        .collect();
    report
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{case, complete, expectations, fail, id};
    use super::evaluate;
    use crate::expectations::Expected;
    use crate::report::{Outcome, Stage};

    fn skip(name: &str) -> crate::report::CaseResult {
        case(
            name,
            Outcome::Skip {
                reason: "later".into(),
            },
        )
    }

    #[test]
    fn unlisted_failure_fails_stage() {
        let report = evaluate(
            Stage::Conformance,
            &[fail("c")],
            &expectations(&[]),
            &complete(),
        );
        assert_eq!(report.unexpected.len(), 1);
        assert!(report.is_failure());
    }

    #[test]
    fn unlisted_skip_or_error_fails_stage() {
        let error = case(
            "e",
            Outcome::Error {
                message: "dataset download failed".into(),
            },
        );
        let report = evaluate(
            Stage::Conformance,
            &[skip("s"), error],
            &expectations(&[]),
            &complete(),
        );
        assert_eq!(report.unexpected.len(), 2);
        assert!(report.is_failure());
    }

    #[test]
    fn a_timeout_fails_the_stage_even_when_the_case_is_expected_to_fail() {
        let secs = std::time::Duration::from_secs;
        let budget = crate::report::CaseBudget::new(secs(30), secs(300));
        let hung = case("b", Outcome::over_cpu(budget, secs(31), secs(40)));
        let listed = expectations(&[("b", Expected::Fail)]);
        let report = evaluate(Stage::Conformance, &[hung], &listed, &complete());
        assert_eq!((report.failed, report.expected), (1, 0));
        assert_eq!(report.unexpected.len(), 1);
        assert!(report.is_failure());
        let summary = report.unexpected[0].outcome.summary();
        assert!(
            summary.contains("timed out") && summary.contains("31000 ms of CPU"),
            "{summary}"
        );
    }

    #[test]
    fn a_refused_outbound_host_fails_the_stage() {
        let mut report = evaluate(
            Stage::ClientIntegration,
            &[case("p", Outcome::Pass)],
            &expectations(&[]),
            &complete(),
        );
        assert!(!report.is_failure());
        report.refused_hosts = vec!["api.sanity.io".to_owned()];
        assert!(report.is_failure());
    }

    #[test]
    fn listed_failure_does_not_fail_stage() {
        let listed = expectations(&[("b", Expected::Fail), ("s", Expected::Skip)]);
        let report = evaluate(
            Stage::Conformance,
            &[fail("b"), skip("s")],
            &listed,
            &complete(),
        );
        assert_eq!(report.expected, 2);
        assert!(!report.is_failure());
    }

    #[test]
    fn listed_case_that_passes_is_an_unexpected_pass() {
        let listed = expectations(&[("b", Expected::Fail)]);
        let report = evaluate(
            Stage::Conformance,
            &[case("b", Outcome::Pass)],
            &listed,
            &complete(),
        );
        assert_eq!(report.unexpected_passes, vec![id("b")]);
        assert!(report.is_failure());
    }

    #[test]
    fn a_listed_failure_the_upstream_suite_now_skips_fails_until_blessed() {
        let reason = crate::expectations::upstream_skip_reason(Some("needs a GPU"));
        let listed = expectations(&[("b", Expected::Fail), ("c", Expected::Fail)]);
        let results = [
            case("b", Outcome::Skip { reason }),
            case(
                "c",
                Outcome::Skip {
                    reason: "later".into(),
                },
            ),
        ];
        let report = evaluate(Stage::E2e, &results, &listed, &complete());
        assert_eq!(report.upstream_skips.len(), 1);
        assert_eq!(report.upstream_skips[0].id, id("b"));
        assert_eq!(
            report.unexpected.len(),
            1,
            "a skip the runner did not generate"
        );
        assert!(report.is_failure());
    }

    #[test]
    fn listed_status_must_match_the_outcome() {
        let listed = expectations(&[("b", Expected::Skip)]);
        let report = evaluate(Stage::Conformance, &[fail("b")], &listed, &complete());
        assert_eq!(report.unexpected.len(), 1);
    }

    #[test]
    fn flaky_counts_as_pass_but_is_reported() {
        let report = evaluate(
            Stage::Conformance,
            &[case("f", Outcome::Flaky)],
            &expectations(&[]),
            &complete(),
        );
        assert_eq!((report.passed, report.flaky.clone()), (1, vec![id("f")]));
        assert!(!report.is_failure());

        let listed = expectations(&[("f", Expected::Flaky)]);
        for outcome in [Outcome::Flaky, fail("f").outcome] {
            let report = evaluate(
                Stage::Conformance,
                &[case("f", outcome)],
                &listed,
                &complete(),
            );
            assert!(!report.is_failure());
        }
    }

    #[test]
    fn flaky_listed_case_that_passes_cleanly_is_an_unexpected_pass() {
        let listed = expectations(&[("f", Expected::Flaky)]);
        let results = [case("f", Outcome::Pass)];
        let report = evaluate(Stage::Conformance, &results, &listed, &complete());
        assert_eq!(report.unexpected_passes, vec![id("f")]);
        assert!(report.is_failure());
    }

    #[test]
    fn fail_expectation_does_not_absorb_an_error() {
        let listed = expectations(&[("e", Expected::Fail)]);
        let error = case(
            "e",
            Outcome::Error {
                message: "server did not start".into(),
            },
        );
        let report = evaluate(Stage::Conformance, &[error], &listed, &complete());
        assert_eq!(report.unexpected.len(), 1);
        assert!(report.is_failure());
    }

    #[test]
    fn wired_stage_without_results_fails() {
        let report = evaluate(Stage::Unit, &[], &expectations(&[]), &complete());
        assert!(report.no_results && report.is_failure());
    }

    #[test]
    fn duplicate_ids_fail_stage() {
        let results = [case("d", Outcome::Pass), case("d", Outcome::Pass)];
        let report = evaluate(
            Stage::Conformance,
            &results,
            &expectations(&[]),
            &complete(),
        );
        assert_eq!(report.duplicates, vec![id("d")]);
        assert!(report.is_failure());
    }

    #[test]
    fn stale_expectation_is_a_warning_of_complete_runs_only() {
        let listed = expectations(&[("old", Expected::Fail)]);
        let ran = [case("new", Outcome::Pass)];
        let report = evaluate(Stage::Conformance, &ran, &listed, &complete());
        assert_eq!(report.stale_expectations, vec![id("old")]);
        assert!(!report.is_failure());

        let report = evaluate(Stage::Conformance, &ran, &listed, &[].into());
        assert_eq!(report.stale_expectations, vec![]);
    }

    #[test]
    fn not_wired_stage_is_one_skip_and_no_failure() {
        let report = super::StageReport::not_wired(Stage::E2e);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.skips[0].id.to_string(), "e2e:not-wired");
        assert!(matches!(report.skips[0].outcome, Outcome::Skip { .. }));
        assert!(!report.is_failure());
    }

    #[test]
    fn coverage_counts_only_suites_that_ran_unfiltered() {
        let results = [
            case("p", Outcome::Pass),
            case("f", Outcome::Flaky),
            fail("x"),
            skip("s"),
        ];
        let report = evaluate(
            Stage::Conformance,
            &results,
            &expectations(&[]),
            &complete(),
        );
        let counts = &report.coverage[&crate::report::SuiteId::new("src")];
        assert_eq!((counts.pass, counts.fail, counts.skip), (2, 1, 1));

        let filtered = evaluate(Stage::Conformance, &results, &expectations(&[]), &[].into());
        assert!(filtered.coverage.is_empty());
    }
}
