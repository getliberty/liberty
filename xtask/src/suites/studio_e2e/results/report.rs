//! Typed view of Playwright's JSON reporter output (`--reporter=json`), for
//! both `--list` runs and real runs. Unknown fields are ignored.

use std::time::Duration;

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

/// The whole report.
#[derive(Debug, Default, Deserialize)]
pub(in crate::suites::studio_e2e) struct JsonReport {
    #[serde(default)]
    pub(in crate::suites::studio_e2e) suites: Vec<Suite>,
    /// Errors outside any test, e.g. a failing global setup.
    #[serde(default)]
    pub(in crate::suites::studio_e2e) errors: Vec<ReportError>,
}

/// A spec file (top level) or a `describe` block (nested).
#[derive(Debug, Deserialize)]
pub(in crate::suites::studio_e2e) struct Suite {
    pub(in crate::suites::studio_e2e) title: String,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) specs: Vec<Spec>,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) suites: Vec<Suite>,
}

/// One `test(...)` declaration.
#[derive(Debug, Deserialize)]
pub(in crate::suites::studio_e2e) struct Spec {
    pub(in crate::suites::studio_e2e) title: String,
    /// The spec file, relative to the config's `testDir`.
    pub(in crate::suites::studio_e2e) file: String,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) line: u32,
    /// One entry per project the spec runs in.
    #[serde(default)]
    pub(in crate::suites::studio_e2e) tests: Vec<Test>,
}

/// A spec in one project.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::suites::studio_e2e) struct Test {
    pub(in crate::suites::studio_e2e) expected_status: ResultStatus,
    pub(in crate::suites::studio_e2e) status: TestOutcome,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) annotations: Vec<Annotation>,
    /// One entry per attempt (retries included); empty when the test never ran.
    #[serde(default)]
    pub(in crate::suites::studio_e2e) results: Vec<TestResult>,
}

/// How a test ended over all its attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::suites::studio_e2e) enum TestOutcome {
    Expected,
    Unexpected,
    Flaky,
    Skipped,
}

/// How one attempt ended (also used for a test's expected status).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::suites::studio_e2e) enum ResultStatus {
    Passed,
    Failed,
    TimedOut,
    Skipped,
    Interrupted,
}

/// One attempt of a test.
#[derive(Debug, Deserialize)]
pub(in crate::suites::studio_e2e) struct TestResult {
    pub(in crate::suites::studio_e2e) status: ResultStatus,
    #[serde(default, deserialize_with = "crate::report::deserialize_opt_millis")]
    pub(in crate::suites::studio_e2e) duration: Option<Duration>,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) errors: Vec<ReportError>,
}

/// An error Playwright recorded.
#[derive(Debug, Deserialize)]
pub(in crate::suites::studio_e2e) struct ReportError {
    #[serde(default)]
    pub(in crate::suites::studio_e2e) message: Option<String>,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) stack: Option<String>,
}

/// A test annotation such as `{type: "skip", description: "..."}`.
#[derive(Debug, Deserialize)]
pub(in crate::suites::studio_e2e) struct Annotation {
    #[serde(rename = "type")]
    pub(in crate::suites::studio_e2e) kind: String,
    #[serde(default)]
    pub(in crate::suites::studio_e2e) description: Option<String>,
}

impl ReportError {
    pub(in crate::suites::studio_e2e) fn new(message: String) -> Self {
        Self {
            message: Some(message),
            stack: None,
        }
    }
}

impl JsonReport {
    pub(in crate::suites::studio_e2e) fn parse(text: &str) -> anyhow::Result<Self> {
        serde_json::from_str(text).context("parsing the Playwright JSON report")
    }

    /// Reads the report at `path`; `None` when Playwright wrote none.
    pub(in crate::suites::studio_e2e) fn read(path: &Utf8Path) -> anyhow::Result<Option<Self>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text)
                .with_context(|| format!("in {path}"))
                .map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {path}")),
        }
    }

    /// The report's top-level errors as one text, `None` when there are none.
    pub(in crate::suites::studio_e2e) fn error_text(&self) -> Option<String> {
        let text = error_text(&self.errors);
        (!text.is_empty()).then_some(text)
    }
}

/// The messages (or stacks) of `errors`, ANSI colours removed, one per paragraph.
pub(in crate::suites::studio_e2e) fn error_text(errors: &[ReportError]) -> String {
    errors
        .iter()
        .filter_map(|error| error.message.as_deref().or(error.stack.as_deref()))
        .map(strip_ansi_escapes::strip_str)
        .collect::<Vec<_>>()
        .join("\n\n")
}
