//! Limits under sharing (`eval::reuse`): sharing never makes a query fail
//! a limit the unshared run passes, and a reused value is still charged for
//! what it hands out, so a query that multiplies a shared value still hits
//! a limit. Generated queries under tight limits: `properties/sharing_limits.rs`.

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{Container, Error, LimitExceeded, MemorySource, Sharing, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// 50 `a` and 200 `b` documents, `n` counting up within each type.
fn source() -> MemorySource {
    let a = (0..50).map(|i| json!({"_id": format!("a{i}"), "_type": "a", "n": i}));
    let b = (0..200).map(|i| json!({"_id": format!("b{i}"), "_type": "b", "n": i}));
    MemorySource::new(a.chain(b).map(Value::from).collect())
}

fn run(
    query: &str,
    sharing: Sharing,
    limits: QueryLimits,
    source: &MemorySource,
) -> Result<Json, Error> {
    Run::default()
        .sharing(sharing)
        .limits(limits)
        .json(query, source)
}

/// The smallest value of the limit `set` writes under which `query` passes
/// with `sharing`; every other limit is the default.
fn smallest(
    query: &str,
    sharing: Sharing,
    source: &MemorySource,
    set: fn(&mut QueryLimits, u64),
) -> u64 {
    let passes = |limit| {
        let mut limits = Limits::DEFAULT.query;
        set(&mut limits, limit);
        match run(query, sharing, limits, source) {
            Ok(_) => true,
            Err(Error::Limit(_)) => false,
            Err(other) => panic!("{query}: {other}"),
        }
    };
    let (mut low, mut high) = (0_u64, 1_u64);
    while !passes(high) {
        low = high;
        high *= 2;
    }
    // Invariant: `low` fails (or is 0), `high` passes.
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if passes(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

/// Shapes whose shared run once needed more than the unshared one (review
/// of M1b Task 6, round 2): a streamed base charged in full at every use,
/// a filter that stops at its first match, and a value counted live and
/// retained at once. Each passes with sharing under the limits the
/// unshared run needs, and returns the same result.
#[test]
fn sharing_never_needs_higher_limits() {
    let source = source();
    for query in [
        "*[_type == 'a']{'x': *[_type == 'b'][n == ^.n]._id}",
        "*[_type == 'a']{'x': *[_type == 'b'][n == ^.n][0]._id}",
        "count(*[_id in *[]._id])",
    ] {
        let limits = QueryLimits {
            max_steps: smallest(query, Sharing::Off, &source, |l, v| l.max_steps = v),
            max_output_values: smallest(query, Sharing::Off, &source, |l, v| {
                l.max_output_values = v;
            }),
            ..Limits::DEFAULT.query
        };
        let on = run(query, Sharing::On, limits, &source);
        let off = run(query, Sharing::Off, limits, &source);
        assert!(on.is_ok(), "{query}: {limits:?}: {on:?}");
        assert_eq!(on.ok(), off.ok(), "{query}");
    }
}

/// The limit a query hits with sharing on.
fn limit_hit(query: &str, limits: QueryLimits) -> LimitExceeded {
    match run(query, Sharing::On, limits, &source()) {
        Err(Error::Limit(limit)) => limit,
        other => panic!(
            "{query}: expected a limit, got {:?}",
            other.map(|_| "a value")
        ),
    }
}

/// A reused value is charged for what it hands out: one output per value
/// kept, and steps for the length of a scalar built from many values (review
/// of M1b Task 6, round 1: n² results for n counted values, and a string the
/// length of the scan handed out for one step).
#[test]
fn reuse_is_charged_for_what_it_hands_out() {
    let outputs = QueryLimits {
        max_output_values: 10_000,
        ..Limits::DEFAULT.query
    };
    assert_eq!(
        limit_hit("*{'all': *[_type != 'x']}", outputs),
        LimitExceeded::OutputSize { limit: 10_000 }
    );
    let steps = QueryLimits {
        max_steps: 20_000,
        ..Limits::DEFAULT.query
    };
    assert_eq!(
        limit_hit("*{'s': array::join(*[]._id, ',')}", steps),
        LimitExceeded::Steps { limit: 20_000 }
    );
}

/// Eleven nested uncorrelated subqueries: unshared the work multiplies per
/// level (about 6^11 steps here), shared it is linear, and charging a reuse
/// by what it hands out (not by replaying its build, which includes the
/// nested reuses) keeps it within the default limits.
#[test]
fn nested_shared_subqueries_stay_linear() {
    let source = MemorySource::new(
        ["a", "b", "c", "d", "e", "f"]
            .into_iter()
            .map(|id| Value::from(json!({"_id": id, "_type": "test"})))
            .collect(),
    );
    let mut query = "*[_id >= 'c' && _type == 'test']._id".to_owned();
    for _ in 0..10 {
        query = format!("*[_id in {query}]._id");
    }
    assert_eq!(
        run(&query, Sharing::On, Limits::DEFAULT.query, &source).ok(),
        Some(json!(["c", "d", "e", "f"]))
    );
}

/// A use that stops early returns the allowance it took. Per outer element,
/// `first` stops its stream at its first match, after about 150 `b`
/// documents, and `count` streams all 200 and is reused. Under an
/// allowance of 250 documents' bytes (a document of three attributes
/// holds its value and its object's [`Container`] bytes) `count` is still
/// cached, so the query takes the steps it takes with the default
/// allowance. Had `first` kept its units, `count` would fall back to
/// evaluating every use, and take more steps.
#[test]
fn early_stops_return_their_allowance() {
    const DOCUMENT: u64 = Value::HELD_BYTES + Container::Object.bytes(3);
    const ALLOWANCE: u64 = 250 * DOCUMENT;
    let query = concat!(
        "*[_type == 'a' && n < 6]{",
        "'first': *[_type == 'b'][n == ^.n + 150][0]._id, ",
        "'count': count(*[_type == 'b'][n >= ^.n])}"
    );
    let source = source();
    let tight = smallest(query, Sharing::On, &source, |limits, steps| {
        limits.max_steps = steps;
        limits.memory.cache = ALLOWANCE;
    });
    let default = smallest(query, Sharing::On, &source, |limits, steps| {
        limits.max_steps = steps;
    });
    assert_eq!(
        tight, default,
        "{query}: steps under an allowance of {ALLOWANCE} bytes"
    );
}
