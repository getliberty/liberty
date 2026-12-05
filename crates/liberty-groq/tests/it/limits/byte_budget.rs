//! Byte budgets (SEC-1): one query can never make the evaluator allocate
//! unbounded memory. Text an evaluation builds (`+`, `array::join`,
//! `pt::text`, `lower`/`upper`, …) is charged before it is allocated, and
//! the serialised result is capped, both against
//! `QueryLimits::memory.output`. Hostile queries fail fast with
//! [`LimitExceeded::OutputBytes`] and peak allocation stays near the limit,
//! measured by `allocation-counter` (per thread, deterministic).

use allocation_counter::measure;
use liberty_core::{Limits, QueryLimits};
use liberty_groq::{Error, LimitExceeded, MemorySource, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// The byte budget of these tests.
const LIMIT: u64 = 1 << 20;

/// What a bounded evaluation may allocate beyond [`LIMIT`]: the bound
/// parameters (one 100 KB string or block), the IR and the counters.
const SLACK: u64 = 1 << 20;

/// A 100 KB parameter, as in the audit's exploit.
fn hundred_kb() -> Json {
    json!("x".repeat(100_000))
}

/// `[item, item, …]`, `n` times.
fn repeated(item: &str, n: usize) -> String {
    format!("[{}]", vec![item; n].join(","))
}

/// The default limits with a byte budget of [`LIMIT`].
fn limits() -> QueryLimits {
    QueryLimits {
        memory: liberty_core::EvaluationMemory {
            output: LIMIT,
            ..liberty_core::EvaluationMemory::DEFAULT
        },
        ..Limits::DEFAULT.query
    }
}

/// Evaluates `query` with `$p` bound to `p` under `limits`; the outcome
/// and the peak bytes allocated.
fn run(query: &str, p: Json, limits: QueryLimits) -> (Result<Value, Error>, u64) {
    let setup = Run::default().param("p", p).limits(limits);
    let query = setup.parse(query).unwrap_or_else(|e| panic!("{e}"));
    let source = MemorySource::default();
    let mut outcome = Ok(Value::Null);
    let info = measure(|| outcome = setup.evaluate(&query, &source));
    (outcome, info.bytes_max)
}

fn assert_bounded(query: &str, p: Json) {
    let (outcome, peak) = run(query, p, limits());
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputBytes { limit: LIMIT }))
        ),
        "{}: {outcome:?}",
        &query[..40]
    );
    assert!(peak <= LIMIT + SLACK, "{}: peak {peak} bytes", &query[..40]);
}

/// The audit's `count([$p+$p+…, …])`: the result is one number, yet every
/// element holds a string of 100 concatenated copies.
#[test]
fn concatenation_is_charged_before_it_allocates() {
    let sum = vec!["$p"; 30].join("+");
    assert_bounded(&format!("count({})", repeated(&sum, 30)), hundred_kb());
}

#[test]
fn join_is_charged_before_it_allocates() {
    let query = format!("array::join({}, '')", repeated("$p", 1_000));
    assert_bounded(&query, hundred_kb());
}

#[test]
fn portable_text_is_charged_before_it_allocates() {
    let block = json!({"_type": "block", "children": [
        {"_type": "span", "text": "x".repeat(100_000)},
    ]});
    assert_bounded(&format!("pt::text({})", repeated("$p", 1_000)), block);
}

#[test]
fn case_mapping_is_charged() {
    assert_bounded(&repeated("upper($p)", 1_000), hundred_kb());
}

/// `string::split` of a long text by `''` builds one value per character:
/// its parts are counted against the output limit before they are built.
#[test]
fn split_is_counted_before_it_allocates() {
    let limits = QueryLimits {
        max_output_values: 10_000,
        ..limits()
    };
    let (outcome, peak) = run("string::split($p, '')", hundred_kb(), limits);
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputSize { limit: 10_000 }))
        ),
        "{outcome:?}"
    );
    assert!(peak <= SLACK, "peak {peak} bytes");
}

/// Each part of a split is a value of its own, with its own slot and
/// reference counts: a 4 MB text split by `''` is about 160 MB of values.
/// Every value is charged its bytes, so the byte limit bounds structure too
/// (review I1), before anything is split.
#[test]
fn values_are_charged_their_own_bytes() {
    let text = "x".repeat(4 << 20);
    let (outcome, peak) = run("string::split($p, '')", json!(text), limits());
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputBytes { limit: LIMIT }))
        ),
        "{outcome:?}"
    );
    // The parameter is converted once; nothing is split.
    let bound = LIMIT + SLACK + text.len() as u64;
    assert!(peak <= bound, "peak {peak} > {bound} bytes");
}

/// Text that is only tested and dropped (a filter, `count()`) is released,
/// as outputs are: a query within the budget at every moment passes, however
/// much it builds in total.
#[test]
fn dropped_text_is_released() {
    let query = format!("count({}[@ + @ == @ + @])", repeated("$p", 1_000));
    let (outcome, _) = run(&query, hundred_kb(), limits());
    assert_eq!(outcome.ok(), Some(Value::number(1_000.0)));
}

/// `[$p, $p, …]` holds 1,000 references to one string: cheap to evaluate,
/// 100 MB as JSON. Serialisation stops at the budget instead.
#[test]
fn serialisation_is_capped() {
    let value = Run::default()
        .param("p", hundred_kb())
        .value(&repeated("$p", 1_000), &MemorySource::default())
        .unwrap_or_else(|e| panic!("{e}"));
    let mut outcome = Ok(Vec::new());
    let info = measure(|| outcome = value.to_json_bytes(LIMIT, None));
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputBytes { limit: LIMIT }))
        ),
        "{outcome:?}"
    );
    assert!(info.bytes_max <= 2 * LIMIT, "peak {} bytes", info.bytes_max);
}

/// The capped serialiser writes what the uncapped one would.
#[test]
fn capped_serialisation_matches_uncapped() {
    let document = json!({
        "_id": "a", "n": 3, "f": 1.5, "neg": -0.0, "big": 1e300, "huge": 1e21,
        "list": [null, true, "x\"\n\u{1}é😀", [1, 2], {"z": 1, "a": 2}], "empty": {},
    });
    let value = Value::from(&document);
    let max = Limits::DEFAULT.query.memory.output;
    let bytes = value
        .to_json_bytes(max, None)
        .unwrap_or_else(|e| panic!("{e}"));
    let expected = serde_json::to_vec(&value).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        String::from_utf8_lossy(&bytes),
        String::from_utf8_lossy(&expected)
    );
    assert_eq!(
        value.to_json_bytes(bytes.len() as u64, None).ok(),
        Some(bytes.clone())
    );
    assert!(value.to_json_bytes(bytes.len() as u64 - 1, None).is_err());
}
