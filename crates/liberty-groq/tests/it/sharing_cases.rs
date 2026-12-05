//! Sharing uncorrelated subqueries (`lower::hoist`) never changes what a
//! query returns: known shapes that once broke, each evaluated with sharing
//! on and off. Limits: `limits/sharing.rs`. The general gates are
//! `properties/sharing.rs` (generated queries) and `suite_sharing.rs`.

use liberty_groq::{Error, MemorySource, Sharing, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// Two `a` documents and one `b`.
fn source() -> MemorySource {
    MemorySource::new(
        [
            json!({"_id": "a1", "_type": "a", "n": 1}),
            json!({"_id": "a2", "_type": "a", "n": 2}),
            json!({"_id": "b1", "_type": "b", "n": 1}),
        ]
        .into_iter()
        .map(Value::from)
        .collect(),
    )
}

/// Evaluates `query` with `sharing` and `params`.
fn run(query: &str, sharing: Sharing, params: &Json, source: &MemorySource) -> Result<Json, Error> {
    Run::default()
        .sharing(sharing)
        .params(params.clone())
        .json(query, source)
}

/// The result with sharing on, after checking it equals the one with
/// sharing off.
fn same(query: &str, params: &Json) -> Json {
    let source = source();
    let on = run(query, Sharing::On, params, &source);
    let off = run(query, Sharing::Off, params, &source);
    // `Error` is not `PartialEq`; its debug form names the variant and data.
    assert_eq!(
        format!("{on:?}"),
        format!("{off:?}"),
        "{query} with {params}: sharing on vs off"
    );
    on.unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// Selector predicates run below the `diff::` call's scope: one level for
/// `anywhere`, two for a filter. A `^` reaching past the call correlates
/// the subquery holding it (review of M1b Task 6, round 0).
#[test]
fn selector_predicates_read_at_their_depth() {
    let anywhere = "*[_type=='a'] | order(_id) {_id, 'x': *[_type=='b'][0]{'c': \
        diff::changedAny({'p':1}, {'p':2}, anywhere(^.^._id == 'a1'))}.c}";
    let filter = "*[_type=='a'] | order(_id) {_id, 'x': *[_type=='b'][0]{'c': \
        diff::changedAny({'p':[1]}, {'p':[2]}, p[^.^.^._id == 'a1'])}.c}";
    for query in [anywhere, filter] {
        assert_eq!(
            same(query, &json!({})),
            json!([{"_id": "a1", "x": true}, {"_id": "a2", "x": false}]),
            "{query}"
        );
    }
}

/// A selector whose predicates read nothing outside it is still a path
/// pattern, not a value: only the subquery inside is shared (found by
/// `properties/sharing.rs`: the selector itself was shared and the
/// `diff::` call failed with an internal error).
#[test]
fn a_selector_is_never_shared_itself() {
    let query = "*[n == diff::changedAny({'p':1}, {'p':2}, \
        anywhere(_id >= *[_id == n][$p]{'m': _id}))] | order(_id)._id";
    assert_eq!(same(query, &json!({"p": 0})), json!([]));
}

/// A chain deferred behind a `$p` bracket runs in the bracket's own scope,
/// so a `^` in it reads the enclosing element (review of M1b Task 6,
/// round 1: it was walked one level too deep and shared).
#[test]
fn parameter_brackets_read_at_their_own_depth() {
    let p = json!({"p": 0});
    assert_eq!(
        same(
            "*[_type=='a'] | order(_id) {_id, 'x': *[_type=='b'][^._id=='a1'][$p]._id}",
            &p
        ),
        json!([{"_id": "a1", "x": "b1"}, {"_id": "a2", "x": null}])
    );
    assert_eq!(
        same(
            "*[_type=='a'] | order(_id) {_id, 'x': *[_type=='b'][$p]{'m': ^._id}}",
            &p
        ),
        json!([{"_id": "a1", "x": {"m": "a1"}}, {"_id": "a2", "x": {"m": "a2"}}])
    );
    assert_eq!(
        same(
            "*[_type=='a'] | order(_id) {_id, 'x': *[_type=='b'][0..$p+1][^.n==1].n}",
            &p
        ),
        json!([{"_id": "a1", "x": [1]}, {"_id": "a2", "x": []}])
    );
}
