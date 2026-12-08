//! groq-suite cases through `PgSource` (task R2, gated on the M1b
//! evaluator).
//!
//! Every valid in-scope case of the official GROQ test suite (the
//! `suite.ndjson` named by `$LIBERTY_GROQ_SUITE`) is evaluated over its dataset stored in PostgreSQL (raw perspective,
//! pushdown on and off) and over a `MemorySource` of the same documents;
//! the results (or error messages) must be equal. This is differential:
//! the suite's expected results are the conformance runner's job.
//!
//! Stored bodies need the system fields the `documents` check constraints require, so
//! missing ones are added (to both sides). A dataset the store cannot hold
//! (a document without a string `_id`, or two with the same `_id`) is
//! outside the store's domain; its cases are counted and printed, and the
//! count is asserted so a change is noticed.
//!
//! Evaluation runs with a step limit ([`STEP_LIMIT`]): until the evaluator
//! hoists uncorrelated subqueries, a deeply nested `*[_id in *[…]]` costs
//! (documents)^(depth) scans, one SQL statement each through `PgSource`.
//! A case over the limit fails alike on every source (the same error), so
//! it still compares; how many did is printed.
//!
//! Part of the verify gate:
//! it is the end-to-end proof that pushdown is exact. It runs wherever the
//! GROQ crate's suite tests run, reading the pinned suite file from
//! `$LIBERTY_GROQ_SUITE`, which the `unit` stage of `cargo xtask verify`
//! sets (the full run, and `--affected` when `liberty-store` is tested).
//! Without it the test prints a note and passes, as those tests do
//! (`liberty-groq/tests/it/suite_load.rs`). Every dataset is seeded up
//! front as its own dataset; the cases then run one after the other,
//! each opening a snapshot per store. About 50 s of CPU in a debug build
//! (10,218 cases), but mostly round trips, so its wall time follows the
//! machine's load: it has its own nextest timeout (`.config/nextest.toml`).
//! Run it alone with
//! `LIBERTY_GROQ_SUITE=<pinned checkout>/suite.ndjson
//! cargo nextest run -p liberty-store -E 'test(suite_cases_evaluate_alike)'`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use liberty_core::Perspective;
use liberty_groq::{
    DateTime, DocumentSource, Error, EvalContext, LimitExceeded, MemorySource, Params, Value,
    evaluate, parse,
};
use liberty_store::{DatasetHandle, ReadAccess, overlay};
use serde_json::Value as Json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::dataset::{Fixture, open_blocking, with_system};

/// The suite file.
const SUITE_ENV: &str = "LIBERTY_GROQ_SUITE";
/// Cases whose dataset the store cannot hold (see the module docs).
const UNSTORABLE_CASES: usize = 0;
/// Evaluation steps per case (see the module docs).
const STEP_LIMIT: u64 = 200_000;

struct Case {
    id: String,
    query: String,
    params: Params,
}

/// Valid in-scope cases grouped by dataset id, and the datasets.
fn load(path: &Path) -> (BTreeMap<String, Vec<Case>>, BTreeMap<String, Vec<Json>>) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut cases: BTreeMap<String, Vec<Case>> = BTreeMap::new();
    let mut datasets = BTreeMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry: Json = serde_json::from_str(line).unwrap();
        match entry["_type"].as_str() {
            Some("dataset") => {
                let docs = entry["documents"].as_array().cloned().unwrap_or_default();
                datasets.insert(entry["_id"].as_str().unwrap().to_owned(), docs);
            }
            Some("test") => {
                let in_scope = entry["version"]
                    .as_str()
                    .is_none_or(|version| version.starts_with(">= 1."));
                let dataset = entry["dataset"]["_ref"].as_str();
                if let (true, true, Some(dataset)) =
                    (in_scope, entry["valid"].as_bool() != Some(false), dataset)
                {
                    cases.entry(dataset.to_owned()).or_default().push(Case {
                        id: entry["_id"].as_str().unwrap().to_owned(),
                        query: entry["query"].as_str().unwrap().to_owned(),
                        params: entry["params"].as_object().cloned().unwrap_or_default(),
                    });
                }
            }
            _ => {}
        }
    }
    (cases, datasets)
}

/// The dataset with system fields, or `None` when the store cannot hold it.
fn storable(docs: &[Json]) -> Option<Vec<Json>> {
    let mut seen = HashSet::new();
    docs.iter()
        .map(|doc| {
            let id = doc.get("_id")?.as_str()?;
            (doc.is_object() && seen.insert(id.to_owned())).then(|| with_system(id, doc.clone()))
        })
        .collect()
}

/// The case's result as JSON text or its error message (`Error` has no
/// `Eq`, so results compare as text), and whether it hit the step limit.
fn run(case: &Case, source: &dyn DocumentSource) -> (Result<String, String>, bool) {
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.clone_from(&case.params);
    cx.limits.max_steps = STEP_LIMIT;
    let result = parse(&case.query).and_then(|query| evaluate(&query, source, &cx));
    let limited = matches!(result, Err(Error::Limit(LimitExceeded::Steps { .. })));
    let text = result
        .map(|value| value.to_json().to_string())
        .map_err(|error| error.to_string());
    (text, limited)
}

/// One storable suite dataset as stored: its handle, and the reference
/// source over the same documents.
struct Stored {
    handle: DatasetHandle,
    memory: MemorySource,
}

/// Stores each `(documents, cases)` group as its own fixture dataset (one
/// statement for every dataset row, then one per dataset's documents),
/// and returns one job per case.
async fn seed(fixture: &Fixture, groups: Vec<(Vec<Json>, Vec<Case>)>) -> Vec<(Case, Arc<Stored>)> {
    let names: Vec<String> = (0..groups.len()).map(|i| format!("s{i}")).collect();
    let handles = fixture.create_datasets(&names).await;
    let mut jobs = Vec::new();
    for ((docs, cases), handle) in groups.into_iter().zip(handles) {
        fixture.insert_into(handle.id, &docs).await;
        let presented = docs.iter().map(Value::from).collect();
        let presented = overlay(presented, &Perspective::Raw, &ReadAccess::All).unwrap();
        let stored = Arc::new(Stored {
            handle,
            memory: MemorySource::new(presented),
        });
        jobs.extend(cases.into_iter().map(|case| (case, Arc::clone(&stored))));
    }
    jobs
}

/// What [`compare`] counted: cases over the step limit, and statements
/// sent through `PgSource` (each source's opening batch and dataset
/// lookup included), the run's work count.
struct Counts {
    over_limit: usize,
    statements: u64,
}

/// Compares every job's case, one after the other on one blocking thread
/// (wider runs cost more CPU on a loaded machine). A mismatch panics with the case.
async fn compare(fixture: &Fixture, jobs: Vec<(Case, Arc<Stored>)>) -> Counts {
    let (on, off) = (fixture.on.clone(), fixture.off.clone());
    let compared = tokio::task::spawn_blocking(move || {
        let mut counts = Counts {
            over_limit: 0,
            statements: 0,
        };
        for (case, stored) in &jobs {
            let (expected, limited) = run(case, &stored.memory);
            counts.over_limit += usize::from(limited);
            for store in [&on, &off] {
                let source =
                    open_blocking(store, &stored.handle, &Perspective::Raw, ReadAccess::All);
                let (actual, _) = run(case, &source);
                counts.statements += source.statements();
                assert_eq!(actual, expected, "{}: {}", case.id, case.query);
            }
        }
        counts
    })
    .await;
    match compared {
        Ok(counts) => counts,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn suite_cases_evaluate_alike(pool: PgPoolOptions, connect: PgConnectOptions) {
    let Some(path) = std::env::var_os(SUITE_ENV).map(PathBuf::from) else {
        eprintln!(
            "note: {SUITE_ENV} is not set; skipping the GROQ suite through PgSource \
             (run `cargo xtask verify --stage unit`)"
        );
        return;
    };
    let (cases, datasets) = load(&path);
    let mut unstorable = 0;
    let mut groups = Vec::new();
    for (dataset, cases) in cases {
        match datasets.get(&dataset).and_then(|docs| storable(docs)) {
            Some(docs) => groups.push((docs, cases)),
            None => unstorable += cases.len(),
        }
    }
    let compared = groups.iter().map(|(_, cases)| cases.len()).sum::<usize>();
    let fixture = Fixture::new(pool, connect).await;
    let jobs = seed(&fixture, groups).await;
    let Counts {
        over_limit,
        statements,
    } = compare(&fixture, jobs).await;
    eprintln!(
        "groq-suite through PgSource: {compared} cases equal \
         ({over_limit} over the step limit, {statements} statements), {unstorable} unstorable"
    );
    assert!(compared > 0);
    assert_eq!(unstorable, UNSTORABLE_CASES);
}
