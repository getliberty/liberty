//! Sharing uncorrelated subqueries and indexing correlated ones never
//! changes a result: every suite query that parses is evaluated with both
//! on and both off (`Sharing`, `Indexing`), on its dataset, and both must
//! give the same value or the same error. This is the
//! general proof behind `lower::hoist`'s correlation analysis; the unit
//! tests there only pin known shapes.
//!
//! The shared run uses the product's default limits, never a lower cap, so
//! a shared run that blows up is seen as such (sharing may only help: see
//! `eval::reuse`). The unshared run is capped at [`STEPS`] to keep this
//! test fast; a query over that cap is reported by id, and its shared run
//! must still pass.

use std::collections::HashMap;

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{
    DateTime, Error, EvalContext, Indexing, LimitExceeded, MemorySource, ParseOptions, Sharing,
    Value, evaluate, parse_with,
};

use crate::suite_load::{Suite, SuiteTest, load_suite};

/// Every `STRIDE`-th document of a fetched dataset (the movies dataset has
/// 555k): about a thousand, every document type, so joins still match.
const STRIDE: usize = 512;

/// Steps per unshared evaluation. Unshared, a doubly correlated join is
/// cubic in the documents; a run that exceeds this is reported (by id)
/// instead of compared, and its shared run must pass.
const STEPS: u64 = 20_000_000;

/// How many suite queries may exceed [`STEPS`] unshared. Today one: eleven
/// nested uncorrelated filters over six documents, 6^11 steps unshared and
/// a few hundred shared. More means a new query or a regression to look at.
const MAX_BUDGET_BOUND: usize = 1;

/// How one test came out with sharing on and off.
enum Verdict {
    Same {
        evaluated: bool,
    },
    /// The unshared run ran out of [`STEPS`]; the shared one passed.
    BudgetBound,
    Different,
}

fn verdict(test: &SuiteTest, source: &MemorySource) -> (Verdict, String) {
    let (shared, evaluated) = outcome(
        test,
        source,
        (Sharing::On, Indexing::On),
        Limits::DEFAULT.query,
    );
    let capped = QueryLimits {
        max_steps: STEPS,
        ..Limits::DEFAULT.query
    };
    let (unshared, _) = outcome(test, source, (Sharing::Off, Indexing::Off), capped);
    let (shared_text, unshared_text) = (describe(&shared), describe(&unshared));
    let detail = format!("  shared:   {shared_text}\n  unshared: {unshared_text}");
    let verdict = match (&shared, &unshared) {
        // Every suite query must pass at the product's limits when shared.
        (Err(Error::Limit(_)), _) => Verdict::Different,
        (_, Err(Error::Limit(LimitExceeded::Steps { limit: STEPS }))) => Verdict::BudgetBound,
        _ if shared_text == unshared_text => Verdict::Same { evaluated },
        _ => Verdict::Different,
    };
    (verdict, detail)
}

/// The outcome of parsing and evaluating `test`: the result's JSON, or the
/// error. Whether it evaluated at all.
fn outcome(
    test: &SuiteTest,
    source: &MemorySource,
    (sharing, indexing): (Sharing, Indexing),
    limits: QueryLimits,
) -> (Result<String, Error>, bool) {
    let options = ParseOptions {
        sharing,
        indexing,
        ..test.options()
    };
    let query = match parse_with(&test.query, &options) {
        Ok(query) => query,
        Err(error) => return (Err(error), false),
    };
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.clone_from(&test.params);
    cx.limits = limits;
    let result = evaluate(&query, source, &cx).map(|value| value.to_json().to_string());
    (result, true)
}

/// An outcome as text, comparable across both runs (`Error` is not
/// `PartialEq`; its debug form names the variant and data).
fn describe(outcome: &Result<String, Error>) -> String {
    match outcome {
        Ok(json) => json.clone(),
        Err(error) => format!("error: {error:?}"),
    }
}

/// The documents `test` runs on: its inline dataset, else a sample of the
/// fetched one; none when it names no dataset.
fn source(suite: &Suite, test: &SuiteTest) -> MemorySource {
    let Some(id) = &test.dataset else {
        return MemorySource::default();
    };
    match suite.inline.get(id) {
        Some(documents) => MemorySource::new(documents.iter().cloned().map(Value::from).collect()),
        None => MemorySource::new(suite.fetched_sample(id, STRIDE)),
    }
}

#[test]
fn sharing_never_changes_a_result() {
    let Some(suite) = load_suite() else { return };
    let mut compared = 0;
    let (mut differences, mut budget_bound) = (Vec::new(), Vec::new());
    // Each dataset is built once, on its first test.
    let mut sources: HashMap<Option<&str>, MemorySource> = HashMap::new();
    for test in &suite.tests {
        let source = sources
            .entry(test.dataset.as_deref())
            .or_insert_with(|| source(&suite, test));
        let (verdict, detail) = verdict(test, source);
        match verdict {
            Verdict::Same { evaluated } => compared += usize::from(evaluated),
            Verdict::BudgetBound => budget_bound.push(test.id.as_str()),
            Verdict::Different => {
                differences.push(format!("{}: {:?}\n{detail}", test.id, test.query));
            }
        }
    }
    eprintln!(
        "sharing on/off compared on {compared} suite queries; unshared over {STEPS} steps \
         (shared passed): {budget_bound:?}"
    );
    assert!(
        budget_bound.len() <= MAX_BUDGET_BOUND,
        "{} queries exceed {STEPS} steps unshared (at most {MAX_BUDGET_BOUND}): {budget_bound:?}",
        budget_bound.len()
    );
    assert!(
        differences.is_empty(),
        "{} queries differ with sharing on and off:\n{}",
        differences.len(),
        differences.join("\n")
    );
}
