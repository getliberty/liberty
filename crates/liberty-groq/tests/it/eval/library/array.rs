//! `array::` functions.

use liberty_groq::{Error, LimitExceeded, MemorySource, Value};
use serde_json::json;

use crate::harness::{Run, check};

#[test]
fn array_join() {
    check(&[
        ("array::join(['a', 'b', 'c'], '-')", json!("a-b-c")),
        ("array::join(['a', 'b', 'c'], '')", json!("abc")),
        (
            "array::join(['a', 1, true, 1.5, 1e21], ',')",
            json!("a,1,true,1.5,1e+21"),
        ),
        ("array::join([], '-')", json!("")),
        ("array::join([1, {'x': 42}], ',')", json!(null)),
        ("array::join([1, [64]], ',')", json!(null)),
        ("array::join([1, null], ',')", json!(null)),
        ("array::join('x', '')", json!(null)),
        ("array::join(null, '')", json!(null)),
        ("array::join(['a'], 42)", json!(null)),
        ("array::join(['a'], null)", json!(null)),
        ("array::join(['a'], [])", json!(null)),
    ]);
}

#[test]
fn array_compact() {
    check(&[
        (
            "array::compact(['a', null, 23, true, null])",
            json!(["a", 23, true]),
        ),
        ("array::compact([null])", json!([])),
        ("array::compact([])", json!([])),
        ("array::compact([[null], {}])", json!([[null], {}])),
        ("array::compact('x')", json!(null)),
        ("array::compact(42)", json!(null)),
        ("array::compact(null)", json!(null)),
        ("array::compact({})", json!(null)),
        ("array::compact(true)", json!(null)),
    ]);
}

#[test]
fn array_unique() {
    check(&[
        ("array::unique([1, 2, 3, 3, 2, 9])", json!([1, 2, 3, 9])),
        (
            "array::unique([1, '1', null, true, null, true, false, 'a', 'a'])",
            json!([1, "1", null, true, false, "a"]),
        ),
        ("array::unique([0, -0])", json!([0])),
        (
            "array::unique([[42], [42], {'a': 1}, {'a': 1}])",
            json!([[42], [42], {"a": 1}, {"a": 1}]),
        ),
        ("array::unique([])", json!([])),
        ("array::unique('x')", json!(null)),
        ("array::unique(null)", json!(null)),
        ("array::unique({})", json!(null)),
    ]);
}

#[test]
fn array_intersects() {
    check(&[
        ("array::intersects(['1', '2'], [1, '1', null])", json!(true)),
        (
            "array::intersects(['2'], [1, '1', null, {'a': 42}])",
            json!(false),
        ),
        ("array::intersects([null], [1, null])", json!(true)),
        ("array::intersects([false, 0], [true, false])", json!(true)),
        ("array::intersects([0], [-0])", json!(true)),
        ("array::intersects([[1]], [[1]])", json!(false)),
        ("array::intersects([{'a': 42}], [{'a': 42}])", json!(false)),
        ("array::intersects([1], [])", json!(false)),
        ("array::intersects([], [])", json!(false)),
        ("array::intersects('foo', [1])", json!(null)),
        ("array::intersects([1], 42)", json!(null)),
        ("array::intersects([1], null)", json!(null)),
        ("array::intersects({'a': 1}, [1])", json!(null)),
    ]);
}

#[test]
fn array_unique_charges_the_output_budget() {
    let documents = (0..8)
        .map(|i| Value::from(json!({"_id": format!("d{i}")})))
        .collect();
    let source = MemorySource::new(documents);
    let mut setup = Run::default();
    setup.cx.limits.max_output_values = 12;
    let run = |query: &str| setup.value(query, &source);
    // Producing the documents costs 8 values: within the limit on its own.
    assert!(run("*").is_ok());
    // The 8 kept documents would cost 8 more, which the limit refuses.
    let result = run("array::unique(*)");
    assert!(
        matches!(
            &result,
            Err(Error::Limit(LimitExceeded::OutputSize { limit: 12 }))
        ),
        "{result:?}"
    );
}
