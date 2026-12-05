//! Compiling is evaluation too (SEC-1, review C1): constant folding runs
//! the evaluator on literals, so a query of literals alone can ask for
//! gigabytes (`string::split` of a 4 MB literal) or seconds of CPU
//! (`geo::intersects` of two 20,000-vertex lines). [`parse_in`] folds under
//! the caller's limits and deadline, and its charges carry into the
//! evaluation: such a query fails fast with the typed limit, at a peak
//! bounded by the limit and the query's own text.

use allocation_counter::measure;
use liberty_core::{EvaluationMemory, Limits, QueryLimits};
use liberty_groq::{Deadline, Error, LimitExceeded, MemorySource, Value};

use crate::harness::Run;

/// The byte budget of these tests.
const LIMIT: u64 = 1 << 20;

/// A deadline that has already passed.
struct Expired;

impl Deadline for Expired {
    fn expired(&self) -> bool {
        true
    }
}

/// Compiles `query` with `run`, then evaluates it; the outcome and the
/// peak bytes allocated by both.
fn compile_and_run(query: &str, run: &Run) -> (Result<Value, Error>, u64) {
    let mut outcome = Ok(Value::Null);
    let info = measure(|| {
        outcome = run
            .compile(query)
            .and_then(|parsed| run.evaluate(&parsed, &MemorySource::default()));
    });
    (outcome, info.bytes_max)
}

/// `count(string::split("<4 MB>", ""))`: four million one-character
/// strings, about 160 MB of values, from 4 MB of query text.
#[test]
fn a_literal_split_fails_on_the_byte_budget() {
    let text = "x".repeat(4 << 20);
    let query = format!("count(string::split(\"{text}\", \"\"))");
    let run = Run::default().limits(QueryLimits {
        memory: EvaluationMemory {
            output: LIMIT,
            ..EvaluationMemory::DEFAULT
        },
        ..Limits::DEFAULT.query
    });
    let (outcome, peak) = compile_and_run(&query, &run);
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputBytes { limit: LIMIT }))
        ),
        "{outcome:?}"
    );
    // The parser and the IR each hold the literal once; nothing is split.
    let bound = LIMIT + 3 * query.len() as u64 + (1 << 20);
    assert!(peak <= bound, "peak {peak} > {bound} bytes");
}

/// Two 20,000-vertex lines: `4·10⁸` vertex pairs, charged as steps before
/// the uninterruptible intersection runs.
fn intersecting_lines() -> String {
    let line = |offset: u32| {
        let points: Vec<String> = (0..20_000)
            .map(|i| format!("[{},{}]", f64::from(i) / 1_000.0, (i + offset) % 2))
            .collect();
        format!(
            "{{'type': 'LineString', 'coordinates': [{}]}}",
            points.join(",")
        )
    };
    format!("geo::intersects({}, {})", line(0), line(1))
}

#[test]
fn a_literal_geo_intersection_fails_on_the_step_limit() {
    let run = Run::default().limits(QueryLimits {
        max_steps: 10_000_000,
        ..Limits::DEFAULT.query
    });
    let (outcome, _) = compile_and_run(&intersecting_lines(), &run);
    assert!(
        matches!(outcome, Err(Error::Limit(LimitExceeded::Steps { .. }))),
        "{outcome:?}"
    );
}

#[test]
fn a_literal_geo_intersection_stops_at_the_deadline() {
    let run = Run::default().deadline(Expired);
    let (outcome, _) = compile_and_run(&intersecting_lines(), &run);
    assert!(
        matches!(outcome, Err(Error::Limit(LimitExceeded::Deadline))),
        "{outcome:?}"
    );
}
