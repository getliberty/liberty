//! The suite's cases (from `vitest list --json`) and their results (from
//! vitest's JSON reporter). A case's id is `<file>::<full name>`, the file
//! relative to the checkout and the name its `describe` titles and its own
//! joined by ` > `.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

use super::SUITE_ID;
use crate::report::{CaseId, CaseResult, CaseTiming, Outcome, SuiteId};

/// The crate a failing case most likely points at.
const HINT_CRATE: &str = "liberty-api";

/// One integration test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Case {
    pub(super) id: CaseId,
    /// Relative to the checkout.
    pub(super) file: String,
    pub(super) name: String,
}

#[derive(Deserialize)]
struct Listed {
    name: String,
    file: String,
}

/// Reads `vitest list --json` output; two tests of one file with one name
/// are an error (their ids would collide).
pub(super) fn listed(json: &str, checkout: &Utf8Path) -> anyhow::Result<Vec<Case>> {
    let listed: Vec<Listed> = serde_json::from_str(json).context("parsing `vitest list --json`")?;
    let mut cases: Vec<Case> = listed
        .into_iter()
        .map(|test| {
            let file = relative(&test.file, checkout)?;
            Ok(case(file, test.name))
        })
        .collect::<anyhow::Result<_>>()?;
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(pair) = cases.windows(2).find(|p| p[0].id == p[1].id) {
        anyhow::bail!("two integration tests share the id `{}`", pair[0].id);
    }
    anyhow::ensure!(!cases.is_empty(), "`vitest list` found no integration test");
    Ok(cases)
}

fn case(file: String, name: String) -> Case {
    Case {
        id: CaseId::new(SuiteId::new(SUITE_ID), format!("{file}::{name}")),
        file,
        name,
    }
}

fn relative(file: &str, checkout: &Utf8Path) -> anyhow::Result<String> {
    file.strip_prefix(&format!("{checkout}/"))
        .map(str::to_owned)
        .with_context(|| format!("test file {file} is outside {checkout}"))
}

/// Vitest's JSON report (`--reporter=json`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    test_results: Vec<FileResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileResult {
    /// The absolute file.
    name: String,
    /// Why the file failed as a whole (e.g. it did not load).
    #[serde(default)]
    message: String,
    assertion_results: Vec<Assertion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assertion {
    ancestor_titles: Vec<String>,
    title: String,
    status: String,
    #[serde(default)]
    failure_messages: Vec<String>,
    #[serde(default, deserialize_with = "crate::report::deserialize_opt_millis")]
    duration: Option<Duration>,
}

#[derive(Default)]
struct ParsedReport {
    outcomes: BTreeMap<CaseId, Outcome>,
    timings: BTreeMap<CaseId, CaseTiming>,
    file_errors: BTreeMap<String, String>,
}

fn parse_report(json: &str, checkout: &Utf8Path) -> anyhow::Result<ParsedReport> {
    let report: Report = serde_json::from_str(json).context("parsing vitest's JSON report")?;
    let mut parsed = ParsedReport::default();
    for file in report.test_results {
        let relative = relative(&file.name, checkout)?;
        if !file.message.is_empty() {
            parsed.file_errors.insert(relative.clone(), file.message);
        }
        for test in file.assertion_results {
            let name = test
                .ancestor_titles
                .iter()
                .chain(std::iter::once(&test.title))
                .cloned()
                .collect::<Vec<_>>()
                .join(" > ");
            let id = case(relative.clone(), name).id;
            if let Some(duration) = test.duration {
                parsed
                    .timings
                    .insert(id.clone(), CaseTiming::new(id.clone(), duration));
            }
            parsed
                .outcomes
                .insert(id, outcome(&test.status, &test.failure_messages)?);
        }
    }
    Ok(parsed)
}

/// One result per case of `cases`, plus the reported timings in case order,
/// from the report `json` (`None` when vitest wrote none); `missing` explains
/// a case the report lacks.
pub(super) fn results(
    cases: &[Case],
    json: Option<&str>,
    checkout: &Utf8Path,
    missing: &str,
) -> anyhow::Result<(Vec<CaseResult>, Vec<CaseTiming>)> {
    let mut parsed = match json {
        Some(json) => parse_report(json, checkout)?,
        None => ParsedReport::default(),
    };
    let mut results = Vec::with_capacity(cases.len());
    let mut timings = Vec::new();
    for case in cases {
        let outcome = parsed
            .outcomes
            .remove(&case.id)
            .unwrap_or_else(|| Outcome::Fail {
                expected: None,
                actual: None,
                diff: parsed.file_errors.get(&case.file).map_or_else(
                    || missing.to_owned(),
                    |error| format!("the file failed: {error}"),
                ),
            });
        if let Some(timing) = parsed.timings.remove(&case.id) {
            timings.push(timing);
        }
        results.push(CaseResult {
            hint_crate: Some(HINT_CRATE.to_owned()),
            ..CaseResult::new(case.id.clone(), case.name.clone(), outcome)
        });
    }
    Ok((results, timings))
}

fn outcome(status: &str, failures: &[String]) -> anyhow::Result<Outcome> {
    Ok(match status {
        "passed" => Outcome::Pass,
        "failed" => Outcome::Fail {
            expected: None,
            actual: None,
            diff: failures
                .first()
                .cloned()
                .unwrap_or_else(|| "failed without a message".to_owned()),
        },
        "pending" | "skipped" | "todo" | "disabled" => Outcome::Skip {
            reason: format!("{status} upstream"),
        },
        other => anyhow::bail!("vitest reported an unknown test status `{other}`"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/c";

    #[test]
    fn listed_tests_become_cases_relative_to_the_checkout() {
        let json = r#"[{"name":"b","file":"/c/test/integration/x.test.ts","location":{"line":1}},
                       {"name":"a","file":"/c/test/integration/x.test.ts"}]"#;
        let cases = listed(json, Utf8Path::new(ROOT)).unwrap();
        assert_eq!(
            cases[0].id.to_string(),
            "client-integration:test/integration/x.test.ts::a"
        );
        let twice = r#"[{"name":"a","file":"/c/t.ts"},{"name":"a","file":"/c/t.ts"}]"#;
        assert!(listed(twice, Utf8Path::new(ROOT)).is_err());
    }

    #[test]
    fn every_case_gets_a_result_and_a_missing_one_fails() {
        let cases = listed(
            r#"[{"name":"ok","file":"/c/a.ts"},{"name":"bad","file":"/c/a.ts"},{"name":"gone","file":"/c/b.ts"}]"#,
            Utf8Path::new(ROOT),
        )
        .unwrap();
        let report = r#"{"testResults":[{"name":"/c/a.ts","message":"","assertionResults":[
            {"ancestorTitles":[],"title":"ok","status":"passed","duration":12.5,"failureMessages":[]},
            {"ancestorTitles":[],"title":"bad","status":"failed","duration":null,"failureMessages":["boom"]}]},
            {"name":"/c/b.ts","message":"Failed to load","assertionResults":[]}]}"#;
        let (results, timings) =
            results(&cases, Some(report), Utf8Path::new(ROOT), "no result").unwrap();
        let by_name: BTreeMap<_, _> = results
            .iter()
            .map(|r| (r.name.as_str(), &r.outcome))
            .collect();
        assert!(matches!(by_name["ok"], Outcome::Pass));
        assert!(matches!(by_name["bad"], Outcome::Fail { diff, .. } if diff == "boom"));
        assert!(
            matches!(by_name["gone"], Outcome::Fail { diff, .. } if diff.contains("Failed to load"))
        );
        assert_eq!(timings.len(), 1);
        assert_eq!(timings[0].id.to_string(), "client-integration:a.ts::ok");
        assert_eq!(timings[0].micros, 12_500);

        let (none, none_timings) =
            super::results(&cases, None, Utf8Path::new(ROOT), "vitest wrote no report").unwrap();
        assert!(none.iter().all(
            |r| matches!(&r.outcome, Outcome::Fail { diff, .. } if diff == "vitest wrote no report")
        ));
        assert_eq!(none_timings, Vec::new());

        let omitted = r#"{"testResults":[{"name":"/c/a.ts","message":"","assertionResults":[
            {"ancestorTitles":[],"title":"ok","status":"passed","failureMessages":[]}]}]}"#;
        let (_, omitted_timings) =
            super::results(&cases, Some(omitted), Utf8Path::new(ROOT), "no result").unwrap();
        assert_eq!(omitted_timings, Vec::new());

        let negative = r#"{"testResults":[{"name":"/c/a.ts","message":"","assertionResults":[
            {"ancestorTitles":[],"title":"ok","status":"passed","duration":-1,"failureMessages":[]}]}]}"#;
        assert!(super::results(&cases, Some(negative), Utf8Path::new(ROOT), "no result").is_err());
    }
}
