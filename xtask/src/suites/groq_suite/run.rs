//! Running suite tests against the `liberty-groq` engine.
//!
//! Every way this runner deviates from evaluating the query and comparing
//! with `json_equal` is copied from groq-js's own runner and cites it
//! (`test/generate.cjs`, groq-js `src/evaluator/evaluate.ts`).
//!
//! Cases are independent (each evaluates one query over a shared, read-only
//! dataset), so they run on the case pool (`suites::run_cases`): across
//! `--jobs` cores, each within the stage's case budget, reported in suite
//! order.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_groq::{DateTime, Error, EvalContext, MemorySource, Params, ParseOptions};
use semver::Version;
use serde_json::Value;

use super::compare::json_equal;
use super::dataset;
use super::entry::{Suite, Test};
use super::score_rank::replace_score_with_pos;
use super::version::Applicability;
use crate::report::{CaseBudget, CaseId, CaseResult, CaseTiming, Outcome, SuiteId};
use crate::suites::{Filter, Finished, Jobs, SuiteRun, map_parallel, run_cases};

/// Id of the source in the manifest, in case ids and in results.
pub(super) const SOURCE_ID: &str = "groq-suite";

/// The crate a failing case most likely points at.
const HINT_CRATE: &str = "liberty-groq";

/// The caller every case runs as, whatever its GROQ version.
/// No upstream runner states an identity. The legacy
/// fixtures assume the caller `someuser`, and the modern cases only check
/// that an identity is defined. One value for every case, no version switch.
const DEFAULT_IDENTITY: &str = "someuser";

/// The documents of every dataset, or why a dataset is unavailable.
type Datasets = HashMap<String, Result<MemorySource, String>>;

/// The id of the case for `test`.
pub(super) fn case_id(test: &Test) -> CaseId {
    CaseId::new(SuiteId::new(SOURCE_ID), test.id.clone())
}

/// How a run of the suite is judged and scheduled.
#[derive(Clone, Debug)]
pub(super) struct Settings {
    /// The pinned GROQ version: a case passes only when it applies to it.
    pub(super) target: Version,
    pub(super) jobs: Jobs,
    pub(super) budget: CaseBudget,
}

/// Runs the tests of `suite`, loaded from the checkout `dir`, that match
/// `filter`, in suite order. Fails only when the case pool cannot start.
pub(super) fn run_suite(
    suite: Suite,
    dir: &Utf8Path,
    filter: &Filter,
    settings: &Settings,
) -> anyhow::Result<SuiteRun> {
    let tests: Vec<Test> = suite
        .tests
        .into_iter()
        .filter(|test| filter.selects(&case_id(test), &test.display_name()))
        .collect();
    // Only the datasets a selected valid case reads: a filtered run of a few
    // cases skips parsing the 281 MB movies dataset.
    let used: HashSet<&str> = tests
        .iter()
        .filter(|test| test.valid)
        .map(|test| test.dataset.id.as_str())
        .collect();
    let datasets: Datasets = suite
        .datasets
        .into_iter()
        .filter(|(id, _)| used.contains(id.as_str()))
        .map(|(id, dataset)| {
            let jobs = settings.jobs;
            let source = dataset::documents(dataset, dir, jobs)
                .and_then(|docs| source(docs, jobs).map_err(|error| format!("{error:#}")));
            (id, source)
        })
        .collect();
    let now = runner_clock()?;
    let heads: Vec<(CaseId, String, String)> = tests
        .iter()
        .map(|test| (case_id(test), test.display_name(), test.query.clone()))
        .collect();
    let target = settings.target.clone();
    let budget = settings.budget;
    let finished = run_cases(
        tests,
        move |test| judge(test, &datasets, now, &target),
        settings.jobs,
        budget,
    )?;
    let mut run = SuiteRun::default();
    for ((id, name, query), finished) in heads.into_iter().zip(finished) {
        run.timings
            .push(CaseTiming::new(id.clone(), finished.wall()));
        run.results.push(CaseResult {
            input: Some(query),
            hint_crate: Some(HINT_CRATE.to_owned()),
            ..CaseResult::new(id, name, outcome(finished, budget))
        });
    }
    Ok(run)
}

/// The outcome of a case the pool ran: over the CPU budget or hung is a
/// `Timeout`, a panic an `Error` (neither is ever expected away: each is a
/// bug in the engine or the runner).
fn outcome(finished: Finished<Outcome>, budget: CaseBudget) -> Outcome {
    match finished {
        Finished::Done { value, .. } => value,
        Finished::OverCpu { cpu, wall } => Outcome::over_cpu(budget, cpu, wall),
        Finished::Hung { wall } => Outcome::hung(budget, wall),
        Finished::Failed { message, .. } => Outcome::Error { message },
    }
}

/// The documents as a source, sorted by `_id` first as groq-js's runner
/// does (`generate.cjs:182-183`, `cmpString` at `generate.cjs:157`:
/// JavaScript `<` on strings, i.e. UTF-16 code unit order, stable). One path
/// for inline and downloaded datasets alike, converted on up to `jobs`
/// threads.
fn source(mut documents: Vec<Value>, jobs: Jobs) -> anyhow::Result<MemorySource> {
    documents.sort_by(|a, b| cmp_id(a.get("_id"), b.get("_id")));
    Ok(MemorySource::new(map_parallel(
        documents,
        jobs,
        liberty_groq::Value::from,
    )?))
}

/// `cmpString(a._id, b._id)`: only two strings are ordered; anything else
/// compares equal (`undefined < x` is false both ways in JavaScript).
fn cmp_id(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a.and_then(Value::as_str), b.and_then(Value::as_str)) {
        (Some(a), Some(b)) => a.encode_utf16().cmp(b.encode_utf16()),
        _ => Ordering::Equal,
    }
}

/// `now()` for the whole run (groq-js `evaluate.ts:796` uses the wall clock
/// when the runner passes no timestamp). A clock before 1970 or past the
/// range of [`DateTime`] is an error: evaluating `now()` at another instant
/// would change case results.
fn runner_clock() -> anyhow::Result<DateTime> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("reading the clock: it is before 1970")?;
    i64::try_from(elapsed.as_millis())
        .ok()
        .and_then(DateTime::from_millis)
        .with_context(|| {
            format!("the clock ({elapsed:?} after 1970) is past the range of a GROQ dateTime")
        })
}

fn context(params: &Params, now: DateTime) -> EvalContext {
    let mut cx = EvalContext::new(now);
    cx.params.clone_from(params);
    cx.identity = Some(DEFAULT_IDENTITY.into());
    cx
}

fn judge(test: &Test, datasets: &Datasets, now: DateTime, target: &Version) -> Outcome {
    let version = match test.version.applicability(target) {
        Applicability::Applies(version) => version,
        Applicability::Requires(requirement) => {
            return Outcome::Skip {
                reason: format!("requires GROQ {requirement}"),
            };
        }
    };
    let options = ParseOptions {
        version,
        ..ParseOptions::default()
    };
    let params = test.params.clone().unwrap_or_default();
    if test.valid {
        judge_valid(test, datasets, &options, &context(&params, now))
    } else {
        judge_invalid(test, &options, &context(&params, now))
    }
}

/// An invalid query passes when it is rejected by the parser or by
/// validation. groq-js's runner expects `parse(query, {params})` to throw
/// (`generate.cjs:263`): groq-js binds parameters while parsing, we bind them
/// in `evaluate`, so a validation error from `evaluate` (over no documents)
/// counts too. Evaluation, limit or unsupported errors never do.
fn judge_invalid(test: &Test, options: &ParseOptions, cx: &EvalContext) -> Outcome {
    let query = match liberty_groq::parse_with(&test.query, options) {
        Err(Error::Parse { .. } | Error::Validation { .. }) => return Outcome::Pass,
        Err(other) => return fail(None, None, format!("expected a rejection, got: {other}")),
        Ok(query) => query,
    };
    match liberty_groq::evaluate(&query, &MemorySource::default(), cx) {
        Err(Error::Validation { .. }) => Outcome::Pass,
        Err(other) => fail(None, None, format!("expected a rejection, got: {other}")),
        Ok(_) => fail(
            None,
            None,
            "expected a rejection, but the query was accepted",
        ),
    }
}

/// A valid query passes only when it evaluates to the expected value. A
/// dataset that could not be fetched is an infrastructure `Error`.
fn judge_valid(
    test: &Test,
    datasets: &Datasets,
    options: &ParseOptions,
    cx: &EvalContext,
) -> Outcome {
    let source = match datasets.get(&test.dataset.id) {
        Some(Ok(source)) => source,
        Some(Err(why)) => {
            return Outcome::Error {
                message: why.clone(),
            };
        }
        None => {
            return Outcome::Error {
                message: format!("unknown dataset {}", test.dataset.id),
            };
        }
    };
    let query = match liberty_groq::parse_with(&test.query, options) {
        Ok(query) => query,
        Err(error) => return fail(Some(&test.result), None, error.to_string()),
    };
    match liberty_groq::evaluate(&query, source, cx) {
        Ok(value) => {
            let mut actual = value.to_json();
            replace_score_with_pos(&mut actual);
            if json_equal(&test.result, &actual) {
                Outcome::Pass
            } else {
                fail(Some(&test.result), Some(&actual), "result differs")
            }
        }
        Err(error) => fail(Some(&test.result), None, error.to_string()),
    }
}

fn fail(expected: Option<&Value>, actual: Option<&Value>, diff: impl Into<String>) -> Outcome {
    Outcome::Fail {
        expected: expected.cloned(),
        actual: actual.cloned(),
        diff: diff.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use serde_json::json;

    use super::{cmp_id, source};

    #[test]
    fn ids_sort_in_utf16_order() {
        // U+FF5E sorts before U+1F600 by code point but after it in UTF-16.
        let (a, b) = (json!("\u{ff5e}"), json!("\u{1f600}"));
        assert_eq!(cmp_id(Some(&a), Some(&b)), Ordering::Greater);
        assert_eq!(cmp_id(None, Some(&b)), Ordering::Equal);
    }

    #[test]
    fn every_dataset_is_sorted_by_id() {
        let docs = vec![json!({"_id": "b"}), json!({"_id": "a"})];
        let jobs = crate::suites::Jobs::available().unwrap();
        let ids: Vec<serde_json::Value> = source(docs, jobs)
            .unwrap()
            .documents()
            .iter()
            .map(|d| d.to_json()["_id"].clone())
            .collect();
        assert_eq!(ids, [json!("a"), json!("b")]);
    }
}
