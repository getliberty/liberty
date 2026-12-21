//! Work inside one call (SEC-15): a `match` or a function that loops over
//! its input is charged steps in proportion to that work, and checks the
//! deadline while it loops, so one call cannot outlast the request.

use std::sync::Arc;

use liberty_groq::{Deadline, Error, GroqVersion, LimitExceeded, MemorySource, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// A deadline that has already passed.
struct Expired;

impl Deadline for Expired {
    fn expired(&self) -> bool {
        true
    }
}

/// The worst case of wildcard matching: a 200,000-unit token against the
/// longest term, `*aaa…ab`, which retries every start (`O(term × token)`,
/// about 2·10⁸ comparisons).
fn pathological() -> (Json, Json) {
    let term = format!("*{}b", "a".repeat(1_022));
    (json!("a".repeat(200_000)), json!(term))
}

/// Both dialects: legacy GROQ has its own `match` rules, metered the same.
const VERSIONS: [GroqVersion; 2] = [GroqVersion::Modern, GroqVersion::Legacy];

/// Evaluates `query` in `version` with the pathological `$text` and
/// `$pattern` bound.
fn run_in(version: GroqVersion, query: &str, setup: &Run) -> Result<Value, Error> {
    let (text, pattern) = pathological();
    setup
        .clone()
        .version(version)
        .param("text", text)
        .param("pattern", pattern)
        .value(query, &MemorySource::default())
}

#[test]
fn match_work_counts_against_the_step_limit() {
    let mut setup = Run::default();
    setup.cx.limits.max_steps = 100_000;
    for version in VERSIONS {
        for query in ["$text match $pattern", "[$text] match $pattern"] {
            let outcome = run_in(version, query, &setup);
            assert!(
                matches!(
                    outcome,
                    Err(Error::Limit(LimitExceeded::Steps { limit: 100_000 }))
                ),
                "{version:?} {query}: {outcome:?}"
            );
        }
    }
}

#[test]
fn match_polls_the_deadline_while_it_works() {
    let mut setup = Run::default();
    setup.cx.deadline = Some(Arc::new(Expired));
    for version in VERSIONS {
        for query in [
            "$text match $pattern",
            "[$text] match $pattern",
            "[{'t': $text}] | score(t match $pattern)",
        ] {
            let outcome = run_in(version, query, &setup);
            assert!(
                matches!(outcome, Err(Error::Limit(LimitExceeded::Deadline))),
                "{version:?} {query}: {outcome:?}"
            );
        }
    }
}

/// Functions that walk their whole input charge a step per element.
#[test]
fn array_functions_charge_their_input() {
    for query in [
        "array::unique($items)",
        "array::compact($items)",
        "array::join($items, ',')",
        "array::intersects($items, [2])",
    ] {
        let mut setup = Run::default().param("items", json!(vec![1; 100_000]));
        setup.cx.limits.max_steps = 10_000;
        let outcome = setup.value(query, &MemorySource::default());
        assert!(
            matches!(outcome, Err(Error::Limit(LimitExceeded::Steps { .. }))),
            "{query}: {outcome:?}"
        );
    }
}

/// Calls whose work grows with their input's size, not its element count
/// alone, charge it before they run (review I2): geometry pairs, the sort's
/// comparisons, deep equality, reductions and long string comparisons.
#[test]
fn size_dependent_calls_charge_their_work() {
    let line = |n: u32| {
        let points: Vec<Json> = (0..n)
            .map(|i| json!([f64::from(i) / 100.0, i % 2]))
            .collect();
        json!({"type": "LineString", "coordinates": points})
    };
    let deep = json!({"p": vec![json!({"v": 1}); 5_000]});
    let cases = [
        ("geo::intersects($a, $b)", line(1_000), line(1_000)),
        (
            "$a | order(@)",
            json!((0..20_000).rev().collect::<Vec<_>>()),
            json!(0),
        ),
        ("diff::changedAny($a, $b, p)", deep.clone(), deep),
        ("math::sum($a)", json!(vec![1; 20_000]), json!(0)),
        (
            "[$b, $b, $b, $b, $b][$a == @]",
            json!("x".repeat(1 << 20)),
            json!("x".repeat(1 << 20)),
        ),
    ];
    for (query, a, b) in cases {
        let mut setup = Run::default().param("a", a).param("b", b);
        setup.cx.limits.max_steps = 10_000;
        let outcome = setup.value(query, &MemorySource::default());
        assert!(
            matches!(outcome, Err(Error::Limit(LimitExceeded::Steps { .. }))),
            "{query}: {outcome:?}"
        );
    }
}

/// `score()` copies each object to set `_score`: a step and an output per
/// attribute, as a splat pays, before the copy is made.
#[test]
fn score_charges_the_attributes_it_copies() {
    let wide: serde_json::Map<String, Json> =
        (0..1_000).map(|i| (format!("k{i}"), json!(i))).collect();
    let items = json!(vec![Json::Object(wide); 100]);
    let mut steps = Run::default().param("items", items.clone());
    steps.cx.limits.max_steps = 10_000;
    let mut outputs = Run::default().param("items", items);
    outputs.cx.limits.max_output_values = 10_000;
    let query = "$items | score(k1 == 1)";
    let source = MemorySource::default();
    assert!(matches!(
        steps.value(query, &source),
        Err(Error::Limit(LimitExceeded::Steps { .. }))
    ));
    assert!(matches!(
        outputs.value(query, &source),
        Err(Error::Limit(LimitExceeded::OutputSize { .. }))
    ));
}
