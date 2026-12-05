//! Generated queries evaluate the same with sharing on and off: random
//! nestings of subqueries whose filters, projections (with spreads and
//! conditional attributes), map bodies, dereferences, `order()` keys,
//! `score()`/`boost()`, `select()`, `coalesce()`, `references()`, ranges,
//! `$p` brackets, slices, custom functions and `diff::` selector predicates
//! read `@`, `^`, `^.^` and `^.^.^`. This is the gate for `lower::hoist`'s
//! correlation analysis; the suite (`suite_sharing.rs`) has too few
//! correlated shapes to catch a scope counted one level off.
//!
//! Under tight limits, sharing may only help: `sharing_limits.rs`. The
//! index of correlated subqueries (`eval::join`, `Indexing`) is on in both
//! runs of these properties, which compare sharing alone; its own property
//! is `joins.rs`.

use liberty_core::QueryLimits;
use liberty_groq::{Error, Indexing, MemorySource, Query, Sharing, Value};
use proptest::prelude::*;
use serde_json::json;

use super::joins::key_term;
use crate::harness::Run;

/// Four documents across two types, with numbers, references and arrays
/// for the selectors.
pub(crate) fn source() -> MemorySource {
    MemorySource::new(
        [
            json!({"_id": "a1", "_type": "a", "n": 1, "p": [{"v": 1}]}),
            json!({"_id": "a2", "_type": "a", "n": 2, "p": [{"v": 2}]}),
            json!({"_id": "b1", "_type": "b", "n": 1, "r": {"_ref": "a1"}}),
            json!({"_id": "b2", "_type": "b", "n": 3, "r": {"_ref": "a2"}}),
        ]
        .into_iter()
        .map(Value::from)
        .collect(),
    )
}

/// A scalar read: the element, one of its parents, a parameter, a constant.
fn read() -> BoxedStrategy<String> {
    prop_oneof![
        Just("n".to_owned()),
        Just("@.n".to_owned()),
        Just("^.n".to_owned()),
        Just("^.^.n".to_owned()),
        Just("^.^.^.n".to_owned()),
        Just("_id".to_owned()),
        Just("^._id".to_owned()),
        Just("$p".to_owned()),
        Just("1".to_owned()),
        Just("'a1'".to_owned()),
    ]
    .boxed()
}

/// A predicate over `inner` expressions: one term, or a conjunction led by
/// the key terms an index answers (`eval::join`).
fn predicate(inner: BoxedStrategy<String>) -> BoxedStrategy<String> {
    let term = term(inner);
    prop_oneof![
        3 => term.clone(),
        1 => (term.clone(), term.clone()).prop_map(|(a, b)| format!("{a} && {b}")),
        1 => (key_term(), term.clone()).prop_map(|(k, t)| format!("{k} && {t}")),
        1 => (key_term(), key_term(), term).prop_map(|(k, l, t)| format!("{k} && ({l} && {t})")),
    ]
    .boxed()
}

/// One predicate term over `inner` expressions.
fn term(inner: BoxedStrategy<String>) -> BoxedStrategy<String> {
    prop_oneof![
        (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{a} == {b}")),
        (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{a} >= {b}")),
        inner.clone().prop_map(|a| format!("defined({a})")),
        (read(), inner.clone()).prop_map(|(a, s)| format!("{a} in {s}")),
        inner.prop_map(|a| format!("{a} in 1..2")),
        Just("references(^._id)".to_owned()),
        Just("references('a1')".to_owned()),
        key_term(),
    ]
    .boxed()
}

/// What may follow a subquery's filter.
fn tail(inner: BoxedStrategy<String>) -> BoxedStrategy<String> {
    prop_oneof![
        Just(String::new()),
        Just("[$p]".to_owned()),
        Just("[0..$p+1]".to_owned()),
        Just("[0]".to_owned()),
        Just("[0..1]".to_owned()),
        Just("._id".to_owned()),
        Just("| order(n desc)".to_owned()),
        (inner.clone(), inner.clone()).prop_map(|(k, m)| format!("{{'k': {k}, 'm': {m}}}")),
        inner.clone().prop_map(|m| format!("[$p]{{'m': {m}}}")),
        predicate(inner.clone()).prop_map(|p| format!("[{p}]")),
        inner.clone().prop_map(|k| format!("| order({k})")),
        predicate(inner.clone()).prop_map(|p| format!("[$p][{p}]")),
        Just("[0...2]".to_owned()),
        Just(".r->_id".to_owned()),
        inner.clone().prop_map(|m| format!(".r->{{_id, 'm': {m}}}")),
        inner.clone().prop_map(|m| format!(".p[]{{v, 'm': {m}}}")),
        inner.clone().prop_map(|m| format!("{{..., 'm': {m}}}")),
        (predicate(inner.clone()), inner.clone())
            .prop_map(|(p, m)| format!("{{_id, {p} => {{'c': {m}}}}}")),
        predicate(inner.clone())
            .prop_map(|p| format!("| score(boost({p}, 2), n > 1) | order(_score desc)")),
        predicate(inner).prop_map(|p| format!("[{p}]{{'f': t::f(@)}}")),
    ]
    .boxed()
}

/// An expression: a read, a subquery, a count or a `diff::` selector call.
fn expression() -> BoxedStrategy<String> {
    read()
        .prop_recursive(4, 32, 4, |inner| {
            prop_oneof![
                (predicate(inner.clone()), tail(inner.clone()))
                    .prop_map(|(p, t)| format!("*[{p}]{t}")),
                (predicate(inner.clone()), tail(inner.clone()))
                    .prop_map(|(p, t)| format!("count(*[{p}]{t})")),
                predicate(inner.clone()).prop_map(|p| format!(
                    "diff::changedAny({{'p':[{{'v':1}}]}}, {{'p':[{{'v':2}}]}}, p[{p}])"
                )),
                predicate(inner.clone())
                    .prop_map(|p| format!("diff::changedAny({{'p':1}}, {{'p':2}}, anywhere({p}))")),
                (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("[{a}, {b}]")),
                (predicate(inner.clone()), inner.clone(), inner.clone())
                    .prop_map(|(p, a, b)| format!("select({p} => {a}, {b})")),
                (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("coalesce({a}, {b})")),
                predicate(inner).prop_map(|p| format!("t::f(*[{p}][0])")),
            ]
        })
        .boxed()
}

/// The custom function the generated queries may call.
pub(crate) const FUNCTIONS: &str = "fn t::f($d) = $d{_id, n, 'k': *[_type == 'b'][0]._id};";

/// A query body (without [`FUNCTIONS`]): per element of the outer scan,
/// the generated expression.
pub(crate) fn body() -> BoxedStrategy<String> {
    prop_oneof![
        expression().prop_map(|e| format!("*[_type == 'a'] | order(_id) {{_id, 'x': {e}}}")),
        predicate(expression()).prop_map(|p| format!("*[{p}] | order(_id)._id")),
        expression().prop_map(|e| format!("*[_type == 'b'] | order(_id) {{'x': {e}}}")),
        expression().prop_map(|e| format!("*[_type == 'a'] | order(_id).p[]{{v, 'x': {e}}}")),
    ]
    .boxed()
}

/// A whole query.
pub(crate) fn query() -> impl Strategy<Value = String> {
    body().prop_map(|body| format!("{FUNCTIONS} {body}"))
}

pub(crate) fn parse(query: &str, sharing: Sharing) -> Result<Query, Error> {
    Run::default().sharing(sharing).parse(query)
}

/// Evaluates `query` with `$p` under `limits`.
pub(crate) fn run(
    query: &Query,
    p: i64,
    limits: QueryLimits,
    source: &MemorySource,
) -> Result<String, Error> {
    Run::default()
        .param("p", json!(p))
        .limits(limits)
        .evaluate(query, source)
        .map(|value| value.to_json().to_string())
}

/// The outcome of `query` with `sharing`, `indexing` and `$p`, comparable
/// by text.
pub(crate) fn outcome(
    query: &str,
    (sharing, indexing): (Sharing, Indexing),
    p: i64,
    source: &MemorySource,
) -> String {
    Run::default()
        .sharing(sharing)
        .indexing(indexing)
        .param("p", json!(p))
        .outcome(query, source)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn sharing_never_changes_a_generated_result(query in query(), p in 0_i64..2) {
        let source = source();
        prop_assert_eq!(
            outcome(&query, (Sharing::On, Indexing::On), p, &source),
            outcome(&query, (Sharing::Off, Indexing::On), p, &source),
            "{} with $p = {}", query, p
        );
    }
}
