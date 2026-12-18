//! Adapter tests against the Playwright JSON fixtures in `xtask/tests/fixtures`.

use super::cases::{self, Case};
use super::report::JsonReport;
use super::status::{NOT_RUN, PlaywrightStatus, to_outcome};
use crate::report::{CaseResult, CaseTiming, Outcome};

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

const INLINE: &str = "studio-e2e:comments/inline.spec.ts::Inline comments: > should create and resolve inline comment";
const OPENS: &str = "studio-e2e:desk/document.spec.ts::opens a document";
const FLAKY: &str = "studio-e2e:desk/document.spec.ts::retries until green";
const SKIPPED: &str = "studio-e2e:desk/document.spec.ts::Nested > Deeper > is skipped";
const KNOWN_BUG: &str = "studio-e2e:pte/known.spec.ts::known bug";
const KNOWN_BUG_FIXED: &str = "studio-e2e:pte/known.spec.ts::known bug, fixed now";
const SERIAL_FIRST: &str = "studio-e2e:pte/known.spec.ts::Serial > first fails";
const SERIAL_NEVER: &str = "studio-e2e:pte/known.spec.ts::Serial > never runs";

fn fixture(name: &str) -> JsonReport {
    let text = std::fs::read_to_string(format!("{FIXTURE_DIR}/{name}")).unwrap();
    JsonReport::parse(&text).unwrap()
}

fn listed() -> Vec<Case> {
    cases::discovered(&fixture("playwright-list.json"))
}

fn ran() -> Vec<CaseResult> {
    ran_with_timings().0
}

fn ran_with_timings() -> (Vec<CaseResult>, Vec<CaseTiming>) {
    cases::merge(
        &listed(),
        Some(&fixture("playwright-results.json")),
        "unused",
    )
}

fn timing(timings: &[CaseTiming], id: &str) -> u64 {
    timings
        .iter()
        .find(|t| t.id.to_string() == id)
        .unwrap()
        .micros
}

fn result<'a>(results: &'a [CaseResult], id: &str) -> &'a CaseResult {
    results.iter().find(|r| r.id.to_string() == id).unwrap()
}

fn skip_reason<'a>(results: &'a [CaseResult], id: &str) -> &'a str {
    match &result(results, id).outcome {
        Outcome::Skip { reason } => reason,
        other => panic!("{id} should be skipped, is {other:?}"),
    }
}

fn failure<'a>(results: &'a [CaseResult], id: &str) -> &'a str {
    match &result(results, id).outcome {
        Outcome::Fail { diff, .. } => diff,
        other => panic!("{id} should fail, is {other:?}"),
    }
}

#[test]
fn discover_parses_list_output() {
    let ids: Vec<String> = listed().iter().map(|case| case.id.to_string()).collect();
    assert_eq!(
        ids,
        [
            INLINE,
            OPENS,
            FLAKY,
            SKIPPED,
            KNOWN_BUG,
            KNOWN_BUG_FIXED,
            SERIAL_FIRST,
            SERIAL_NEVER
        ]
    );
}

#[test]
fn parses_playwright_json_results() {
    let results = ran();

    assert_eq!(results.len(), 8);
    assert!(matches!(result(&results, INLINE).outcome, Outcome::Pass));
    let diff = failure(&results, OPENS);
    assert!(
        diff.starts_with("Error: expect(locator).toBeVisible() failed"),
        "{diff}"
    );
    assert!(
        !diff.contains('\u{1b}'),
        "ANSI escapes are stripped: {diff:?}"
    );
    assert_eq!(
        skip_reason(&results, SKIPPED),
        "skipped upstream: not on this platform"
    );
    assert!(
        results
            .iter()
            .all(|r| r.hint_crate.as_deref() == Some("liberty-api"))
    );
}

#[test]
fn passing_only_on_a_retry_is_flaky_never_a_pass() {
    assert!(matches!(result(&ran(), FLAKY).outcome, Outcome::Flaky));
}

#[test]
fn upstream_test_fail_is_a_skip_whatever_the_outcome() {
    let results = ran();
    // Failed as upstream expects: no credit for "matching" a known bug.
    assert_eq!(
        skip_reason(&results, KNOWN_BUG),
        "upstream expects failure (test.fail): https://github.com/sanity-io/sanity/issues/15261"
    );
    // Passed although upstream expects a failure: still no credit.
    assert_eq!(
        skip_reason(&results, KNOWN_BUG_FIXED),
        "upstream expects failure (test.fail): saving races the navigation"
    );
}

#[test]
fn serial_follow_on_that_never_ran_fails() {
    let results = ran();
    assert_eq!(failure(&results, SERIAL_FIRST), "Error: first broke");
    assert_eq!(failure(&results, SERIAL_NEVER), NOT_RUN);
    assert_eq!(
        NOT_RUN,
        "not run: an earlier test or hook in its serial group failed"
    );
}

#[test]
fn global_setup_failure_makes_every_discovered_case_an_error() {
    let report = JsonReport::parse(
        r#"{"suites": [], "errors": [{"message": "Error: globalSetup: users/me answered 501"}]}"#,
    )
    .unwrap();

    let (results, timings) = cases::merge(&listed(), Some(&report), "playwright exited with 1");

    assert_eq!(results.len(), 8);
    assert_eq!(timings, Vec::new());
    for r in &results {
        assert!(
            matches!(&r.outcome, Outcome::Error { message } if message == "Error: globalSetup: users/me answered 501"),
            "{}: {:?}",
            r.id,
            r.outcome
        );
    }
}

#[test]
fn missing_results_file_makes_every_case_an_error_with_the_runner_text() {
    let (results, timings) = cases::merge(&listed(), None, "playwright timed out after 45 min");
    assert_eq!(timings, Vec::new());
    assert!(results.iter().all(|r| matches!(
        &r.outcome,
        Outcome::Error { message } if message == "playwright timed out after 45 min"
    )));
}

#[test]
fn playwright_timings_sum_retries_and_preserve_zero_durations() {
    let (_, timings) = ran_with_timings();
    assert_eq!(timings.len(), 8);
    assert_eq!(timing(&timings, INLINE), 812_000);
    assert_eq!(timing(&timings, OPENS), 30_012_000);
    assert_eq!(timing(&timings, FLAKY), 190_000);
    assert_eq!(timing(&timings, SKIPPED), 0);
}

#[test]
fn status_mapping_is_total() {
    assert!(matches!(
        to_outcome(PlaywrightStatus::Passed, String::new()),
        Outcome::Pass
    ));
    assert!(matches!(
        to_outcome(PlaywrightStatus::Flaky, String::new()),
        Outcome::Flaky
    ));
    for status in [
        PlaywrightStatus::NotRun,
        PlaywrightStatus::Failed,
        PlaywrightStatus::TimedOut,
        PlaywrightStatus::Interrupted,
    ] {
        assert!(matches!(
            to_outcome(status, "boom".into()),
            Outcome::Fail { ref diff, .. } if diff.contains("boom")
        ));
    }
    for status in [PlaywrightStatus::Skipped, PlaywrightStatus::ExpectedFailure] {
        assert!(matches!(
            to_outcome(status, "why".into()),
            Outcome::Skip { ref reason } if reason == "why"
        ));
    }
}
