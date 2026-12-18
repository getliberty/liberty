//! Reads the `JUnit` report of `cargo nextest run --profile ci` into case results.

use camino::Utf8Path;
use quick_junit::{Report, TestCase, TestCaseStatus, XmlString};

use super::unit::SUITE;
use crate::report::{CaseId, CaseResult, CaseTiming, Outcome, SuiteId};

/// One case per test, with id `unit:<test binary>::<test path>`, plus each
/// timed test's duration. The report is read with `quick-junit`, the crate
/// nextest writes it with.
pub(super) fn parse(
    xml: &str,
    local_report: Option<&Utf8Path>,
) -> anyhow::Result<(Vec<CaseResult>, Vec<CaseTiming>)> {
    let report = Report::deserialize_from_str(xml)?;
    let mut results = Vec::new();
    let mut timings = Vec::new();
    for suite in report.test_suites {
        // The test binary: `<crate>` for a library, `<crate>::<binary>` otherwise.
        let binary = suite.name.as_str().to_owned();
        let hint_crate = binary
            .split_once("::")
            .map_or(binary.as_str(), |(krate, _)| krate)
            .to_owned();
        for case in suite.test_cases {
            let name = format!("{binary}::{}", case.name.as_str());
            let id = CaseId::new(SuiteId::new(SUITE), name.clone());
            if let Some(time) = case.time {
                timings.push(CaseTiming::new(id.clone(), time));
            }
            results.push(CaseResult {
                hint_crate: Some(hint_crate.clone()),
                ..CaseResult::new(id, name, outcome(case, local_report))
            });
        }
    }
    Ok((results, timings))
}

fn outcome(case: TestCase, local_report: Option<&Utf8Path>) -> Outcome {
    match case.status {
        TestCaseStatus::Success { flaky_runs } if flaky_runs.is_empty() => Outcome::Pass,
        TestCaseStatus::Success { .. } => Outcome::Flaky,
        TestCaseStatus::NonSuccess {
            message,
            description,
            ..
        } => Outcome::Fail {
            expected: None,
            actual: None,
            // The description can contain sensitive panic details. Keep
            // those in the original file and point to it in the summary.
            diff: match (message, description, local_report) {
                (Some(summary), Some(body), Some(path)) if summary != body => {
                    format!("{} (details in {path})", summary.as_str())
                }
                (message, description, _) => text(message.or(description)).unwrap_or_default(),
            },
        },
        TestCaseStatus::Skipped { message, .. } => Outcome::Skip {
            reason: text(message).unwrap_or_else(|| "skipped".to_owned()),
        },
    }
}

fn text(value: Option<XmlString>) -> Option<String> {
    value.map(|value| value.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::parse;
    use crate::report::Outcome;

    const XML: &str = include_str!("../../tests/fixtures/nextest-junit.xml");

    const SUMMARY: &str =
        "thread 'rev::tests::rejects_empty_rev' panicked at crates/liberty-core/src/rev.rs:42:9";

    #[test]
    fn keeps_only_the_summary_without_an_in_workspace_report() {
        let (results, _) = parse(XML, None).unwrap();
        let Outcome::Fail { diff, .. } = &results[1].outcome else {
            panic!("expected a failure")
        };
        assert_eq!(diff, SUMMARY);
    }

    #[test]
    fn parses_nextest_junit_into_case_results() {
        let (results, timings) = parse(XML, Some(Utf8Path::new("target/custom.xml"))).unwrap();
        let ids: Vec<_> = results.iter().map(|r| r.id.to_string()).collect();
        assert_eq!(
            ids,
            vec![
                "unit:liberty-core::id::tests::parses_document_id",
                "unit:liberty-core::rev::tests::rejects_empty_rev",
                "unit:liberty-core::rev::tests::retried",
                "unit:xtask::bin/xtask::cli::tests::parses",
            ]
        );
        assert!(matches!(results[0].outcome, Outcome::Pass));
        let Outcome::Fail { diff, .. } = &results[1].outcome else {
            panic!("expected a failure, got {:?}", results[1].outcome);
        };
        assert_eq!(diff, &format!("{SUMMARY} (details in target/custom.xml)"));
        assert!(matches!(results[2].outcome, Outcome::Flaky));
        assert_eq!(results[1].hint_crate.as_deref(), Some("liberty-core"));
        assert_eq!(results[3].hint_crate.as_deref(), Some("xtask"));
        let timing_pairs: Vec<(String, u64)> = timings
            .into_iter()
            .map(|t| (t.id.to_string(), t.micros))
            .collect();
        assert_eq!(
            timing_pairs,
            vec![
                (
                    "unit:liberty-core::id::tests::parses_document_id".to_owned(),
                    10_000,
                ),
                (
                    "unit:liberty-core::rev::tests::rejects_empty_rev".to_owned(),
                    11_000,
                ),
                ("unit:liberty-core::rev::tests::retried".to_owned(), 20_000),
                (
                    "unit:xtask::bin/xtask::cli::tests::parses".to_owned(),
                    1_000
                ),
            ]
        );
    }
}
