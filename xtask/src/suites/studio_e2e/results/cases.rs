//! Turning Playwright reports into the referee's cases.

use std::collections::BTreeMap;
use std::time::Duration;

use super::report::{JsonReport, Suite};
use super::status::{PlaywrightStatus, to_outcome, verdict};
use crate::report::{CaseId, CaseResult, CaseTiming, Outcome, SuiteId};

/// Source id of the Studio e2e suite.
pub(in crate::suites::studio_e2e) const SOURCE_ID: &str = "studio-e2e";
/// The crate most likely responsible when a Studio e2e test fails.
const HINT_CRATE: &str = "liberty-api";
/// Separator of the title path in case ids and names.
const TITLE_SEPARATOR: &str = " > ";

/// One spec found in a report, with its verdict when it ran.
#[derive(Debug)]
pub(in crate::suites::studio_e2e) struct Case {
    pub(in crate::suites::studio_e2e) id: CaseId,
    /// The spec file, relative to the e2e `tests/` directory.
    pub(in crate::suites::studio_e2e) file: String,
    /// Describe titles and the test title, joined with `" > "`.
    pub(in crate::suites::studio_e2e) title: String,
    pub(in crate::suites::studio_e2e) line: u32,
    pub(super) verdict: Option<(PlaywrightStatus, String)>,
    pub(super) duration: Option<Duration>,
}

/// `studio-e2e:<spec file>::<title path>`.
pub(in crate::suites::studio_e2e) fn case_id(file: &str, title: &str) -> CaseId {
    CaseId::new(SuiteId::new(SOURCE_ID), format!("{file}::{title}"))
}

/// Every spec in `report`, in report order. A spec that ran in several
/// projects is one case with the worst verdict.
pub(in crate::suites::studio_e2e) fn discovered(report: &JsonReport) -> Vec<Case> {
    let mut cases = Vec::new();
    for file_suite in &report.suites {
        collect(file_suite, &mut Vec::new(), &mut cases);
    }
    cases
}

fn collect<'a>(suite: &'a Suite, titles: &mut Vec<&'a str>, out: &mut Vec<Case>) {
    for spec in &suite.specs {
        titles.push(&spec.title);
        let title = titles.join(TITLE_SEPARATOR);
        titles.pop();
        let verdict = spec
            .tests
            .iter()
            .filter_map(verdict)
            .max_by_key(|(status, _)| *status);
        let duration = spec
            .tests
            .iter()
            .flat_map(|test| test.results.iter())
            .filter_map(|result| result.duration)
            .reduce(Duration::saturating_add);
        out.push(Case {
            id: case_id(&spec.file, &title),
            file: spec.file.clone(),
            title,
            line: spec.line,
            verdict,
            duration,
        });
    }
    for child in &suite.suites {
        titles.push(&child.title);
        collect(child, titles, out);
        titles.pop();
    }
}

/// Results and timings for every case in `discovered`, taken from `ran` (the
/// report of the run). A discovered case that never ran is an infrastructure
/// `Error` with the report's top-level errors (e.g. a failing global setup) or,
/// without those, `runner_error`. Cases that ran but were not discovered are
/// kept as well (the referee turns them into errors).
pub(in crate::suites::studio_e2e) fn merge(
    discovered: &[Case],
    ran: Option<&JsonReport>,
    runner_error: &str,
) -> (Vec<CaseResult>, Vec<CaseTiming>) {
    let not_run = ran
        .and_then(JsonReport::error_text)
        .unwrap_or_else(|| runner_error.to_owned());
    let mut ran: BTreeMap<CaseId, Case> = ran
        .map_or_else(Vec::new, self::discovered)
        .into_iter()
        .map(|case| (case.id.clone(), case))
        .collect();

    let mut results = Vec::with_capacity(discovered.len());
    let mut timings = Vec::new();
    for case in discovered {
        match ran.remove(&case.id) {
            Some(done) if done.verdict.is_some() => {
                if let Some(duration) = done.duration {
                    timings.push(CaseTiming::new(done.id.clone(), duration));
                }
                results.push(to_result(done, &not_run));
            }
            _ => results.push(not_run_result(case, &not_run)),
        }
    }
    for case in ran.into_values() {
        if case.verdict.is_some()
            && let Some(duration) = case.duration
        {
            timings.push(CaseTiming::new(case.id.clone(), duration));
        }
        results.push(to_result(case, &not_run));
    }
    (results, timings)
}

fn to_result(case: Case, not_run: &str) -> CaseResult {
    let Some((status, detail)) = case.verdict else {
        return not_run_result(&case, not_run);
    };
    result(
        case.id,
        case.title,
        &case.file,
        case.line,
        to_outcome(status, detail),
    )
}

fn not_run_result(case: &Case, error: &str) -> CaseResult {
    let message = error.to_owned();
    let outcome = Outcome::Error { message };
    result(
        case.id.clone(),
        case.title.clone(),
        &case.file,
        case.line,
        outcome,
    )
}

fn result(id: CaseId, name: String, file: &str, line: u32, outcome: Outcome) -> CaseResult {
    CaseResult {
        input: Some(format!("{file}:{line}")),
        hint_crate: Some(HINT_CRATE.to_owned()),
        ..CaseResult::new(id, name, outcome)
    }
}
