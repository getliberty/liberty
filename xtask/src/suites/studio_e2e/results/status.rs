//! Playwright's verdict for one test, and the single mapping from it to the
//! referee's [`Outcome`].

use super::report::{Annotation, ResultStatus, Test, TestOutcome, error_text};
use crate::expectations::upstream_skip_reason;
use crate::report::Outcome;

/// How a test ended, in Playwright's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PlaywrightStatus {
    // Ordered from best to worst: a spec that ran in several projects reports the worst.
    /// Skipped upstream (`test.skip`, `test.fixme`, `describe.skip`).
    Skipped,
    /// Upstream marks the test `test.fail()`: whatever it does says nothing
    /// about Liberty.
    ExpectedFailure,
    Passed,
    /// Passed only on a retry.
    Flaky,
    /// Not run because an earlier test or hook of its serial group failed.
    NotRun,
    Failed,
    TimedOut,
    Interrupted,
}

/// The failure text of a serial follow-on that never ran.
pub(super) const NOT_RUN: &str = "not run: an earlier test or hook in its serial group failed";

/// Maps a Playwright verdict to the referee's outcome. `detail` is the error
/// text of a failure or the reason of a skip.
///
/// This is the only place Playwright statuses become outcomes.
pub(super) fn to_outcome(status: PlaywrightStatus, detail: String) -> Outcome {
    let fail = |prefix: &str| Outcome::Fail {
        expected: None,
        actual: None,
        diff: if prefix.is_empty() {
            detail.clone()
        } else {
            format!("{prefix}\n\n{detail}").trim_end().to_owned()
        },
    };
    match status {
        PlaywrightStatus::Passed => Outcome::Pass,
        PlaywrightStatus::Flaky => Outcome::Flaky,
        PlaywrightStatus::Skipped | PlaywrightStatus::ExpectedFailure => {
            Outcome::Skip { reason: detail }
        }
        PlaywrightStatus::NotRun | PlaywrightStatus::Failed => fail(""),
        PlaywrightStatus::TimedOut => fail("timed out"),
        PlaywrightStatus::Interrupted => fail("interrupted"),
    }
}

/// The verdict of a test and its detail text; `None` when it never ran (no
/// attempts, e.g. because the global setup failed or the run was cut short).
///
/// Upstream intent decides first: a test upstream skips or expects to fail
/// is a skip, however it ended. Only then does the run's outcome count.
pub(super) fn verdict(test: &Test) -> Option<(PlaywrightStatus, String)> {
    let last = test.results.last()?;
    let status = match (test.expected_status, test.status) {
        (ResultStatus::Skipped, _) => PlaywrightStatus::Skipped,
        (ResultStatus::Failed, _) => PlaywrightStatus::ExpectedFailure,
        (_, TestOutcome::Skipped) => PlaywrightStatus::NotRun,
        (_, TestOutcome::Flaky) => PlaywrightStatus::Flaky,
        (_, TestOutcome::Expected) => PlaywrightStatus::Passed,
        (_, TestOutcome::Unexpected) => match last.status {
            ResultStatus::TimedOut => PlaywrightStatus::TimedOut,
            ResultStatus::Interrupted => PlaywrightStatus::Interrupted,
            ResultStatus::Passed | ResultStatus::Failed | ResultStatus::Skipped => {
                PlaywrightStatus::Failed
            }
        },
    };
    let detail = match status {
        PlaywrightStatus::Skipped => skip_reason(&test.annotations),
        PlaywrightStatus::ExpectedFailure => expected_failure_reason(&test.annotations),
        PlaywrightStatus::NotRun => NOT_RUN.to_owned(),
        PlaywrightStatus::Passed | PlaywrightStatus::Flaky => String::new(),
        PlaywrightStatus::Failed | PlaywrightStatus::TimedOut | PlaywrightStatus::Interrupted => {
            error_text(&last.errors)
        }
    };
    Some((status, detail))
}

/// The first description of an annotation of one of `kinds`.
fn described<'a>(annotations: &'a [Annotation], kinds: &[&str]) -> Option<&'a str> {
    annotations
        .iter()
        .filter(|a| kinds.contains(&a.kind.as_str()))
        .find_map(|a| a.description.as_deref())
}

fn skip_reason(annotations: &[Annotation]) -> String {
    upstream_skip_reason(described(annotations, &["skip", "fixme"]))
}

fn expected_failure_reason(annotations: &[Annotation]) -> String {
    let why = described(annotations, &["fail"])
        .or_else(|| described(annotations, &["issue"]))
        .unwrap_or("no reason given");
    format!("upstream expects failure (test.fail): {why}")
}
