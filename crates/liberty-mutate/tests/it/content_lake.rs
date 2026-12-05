//! Where [`Semantics::ContentLake`] departs from `@sanity/mutator`, and the
//! limits both semantics share. Each departure is unverified until its
//! reference-oracle case named in the test has been run against Sanity.
//! The limits both semantics share are tested in `limits.rs`.

use liberty_mutate::{Error, ErrorClass, Patch, Semantics, Target, apply, apply_patch};
use serde_json::{Value, json};

use crate::fixtures;

pub(crate) const BOTH: [Semantics; 2] = [Semantics::MutatorJs, Semantics::ContentLake];

pub(crate) fn patch(raw: Value) -> Patch {
    serde_json::from_value(raw).unwrap_or_else(|e| panic!("{e}"))
}

pub(crate) fn run(doc: &Value, raw: Value, semantics: Semantics) -> Result<Value, Error> {
    apply_patch(&fixtures::doc(doc), &patch(raw), semantics).map(|patched| fixtures::json(&patched))
}

pub(crate) fn ok(doc: &Value, raw: Value, semantics: Semantics) -> Value {
    run(doc, raw, semantics).unwrap_or_else(|e| panic!("{semantics:?}: {e}"))
}

/// Oracle case `distinct-recursive`.
#[test]
fn recursive_descent_changes_each_value_once() {
    let doc = json!({"_id": "a", "a": {"x": {"n": 1}, "n": 5}});
    let raw = json!({"id": "a", "inc": {"a..n": 1}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs),
        json!({"_id": "a", "a": {"x": {"n": 3}, "n": 7}})
    );
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake),
        json!({"_id": "a", "a": {"x": {"n": 2}, "n": 6}})
    );
}

/// Oracle case `distinct-range-lead`.
#[test]
fn a_range_lead_changes_each_element_once() {
    let doc = json!({"_id": "a", "a": [{"n": 1}, {"n": 1}, {"n": 1}]});
    let raw = json!({"id": "a", "inc": {"a[0:2].n": 1}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs)["a"],
        json!([{"n": 3}, {"n": 3}, {"n": 1}])
    );
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake)["a"],
        json!([{"n": 2}, {"n": 2}, {"n": 1}])
    );
}

/// Oracle case `distinct-union`.
#[test]
fn a_union_naming_an_element_twice_changes_it_once() {
    let doc = json!({"_id": "a", "a": [{"n": 1}, {"n": 1}]});
    let raw = json!({"id": "a", "inc": {"a[0,0].n": 1}});
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake)["a"],
        json!([{"n": 2}, {"n": 1}])
    );
    let raw = json!({"id": "a", "inc": {"a[0,0]": 1}});
    let doc = json!({"_id": "a", "a": [1, 1]});
    assert_eq!(ok(&doc, raw, Semantics::ContentLake)["a"], json!([2, 1]));
}

/// Oracle case `distinct-insert-range`.
#[test]
fn a_range_lead_inserts_once_per_array() {
    let doc = json!({"_id": "a", "a": [{"b": [1]}, {"b": [1]}]});
    let raw = json!({"id": "a", "insert": {"after": "a[0:].b[-1]", "items": [2]}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs)["a"],
        json!([{"b": [1, 2, 2]}, {"b": [1, 2, 2]}])
    );
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake)["a"],
        json!([{"b": [1, 2]}, {"b": [1, 2]}])
    );
}

/// Oracle case `range-clip-set`.
#[test]
fn ranges_are_clipped_to_the_array() {
    let doc = json!({"_id": "a", "a": [1, 2, 3]});
    let raw = json!({"id": "a", "set": {"a[1:6]": 0}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs)["a"],
        json!([1, 0, 0, 0, 0, 0])
    );
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake)["a"],
        json!([1, 0, 0, 0])
    );
}

/// Oracle case `order-set-setIfMissing`.
#[test]
fn set_runs_before_set_if_missing() {
    let doc = json!({"_id": "a"});
    let raw = json!({"id": "a", "set": {"a.b": 1}, "setIfMissing": {"a": {"c": 2}}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs),
        json!({"_id": "a", "a": {"c": 2, "b": 1}})
    );
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake),
        json!({"_id": "a", "a": {"b": 1}})
    );
}

/// Oracle cases `order-diffMatchPatch` and `order-diffMatchPatch-inc`:
/// `diffMatchPatch` runs after `set` and `unset`, before `inc`.
#[test]
fn diff_match_patch_runs_after_unset_and_before_inc() {
    let raw = json!({
        "id": "a",
        "unset": ["s"],
        "diffMatchPatch": {"s": "@@ -1,3 +1,3 @@\n-abc\n+xyz\n"},
    });
    let error = run(
        &json!({"_id": "a", "s": "abc"}),
        raw,
        Semantics::ContentLake,
    )
    .err();
    assert_eq!(error.map(|e| e.class()), Some(ErrorClass::Apply));
    let raw = json!({
        "id": "a",
        "set": {"s": "abd"},
        "diffMatchPatch": {"s": "@@ -1,3 +1,3 @@\n-abd\n+abe\n"},
        "inc": {"n": 1},
    });
    let doc = json!({"_id": "a", "s": "abc", "n": 1});
    assert_eq!(
        ok(&doc, raw, Semantics::ContentLake),
        json!({"_id": "a", "s": "abe", "n": 2})
    );
}

/// Oracle case `inc-overflow`.
#[test]
fn inc_overflow_is_an_error() {
    let doc = json!({"_id": "a", "n": 1.7e308});
    let raw = json!({"id": "a", "inc": {"n": 1.7e308}});
    assert_eq!(
        ok(&doc, raw.clone(), Semantics::MutatorJs)["n"],
        Value::Null
    );
    let error = run(&doc, raw, Semantics::ContentLake).err();
    assert_eq!(error.map(|e| e.class()), Some(ErrorClass::Apply));
}

/// Oracle case `trailing-path-text`.
#[test]
fn text_after_a_path_is_an_error() {
    let doc = json!({"_id": "a"});
    let raw = json!({"id": "a", "set": {"a b": 1}});
    assert_eq!(ok(&doc, raw.clone(), Semantics::MutatorJs)["a"], json!(1));
    let error = run(&doc, raw, Semantics::ContentLake).err();
    assert!(matches!(error, Some(Error::PathSyntax { .. })), "{error:?}");
}

#[test]
fn query_patches_apply_to_any_document() {
    let raw = json!({"query": "*[_type == $t]", "params": {"t": "post"}, "set": {"n": 1}});
    let parsed = patch(raw.clone());
    assert!(matches!(&parsed.target, Target::Query { query, .. } if query == "*[_type == $t]"));
    assert_eq!(serde_json::to_value(&parsed).ok(), Some(raw));
    let patched = ok(
        &json!({"_id": "b"}),
        json!({"query": "*", "set": {"n": 1}}),
        Semantics::ContentLake,
    );
    assert_eq!(patched, json!({"_id": "b", "n": 1}));
}

#[test]
fn a_patch_names_one_target() {
    let both = serde_json::from_value::<Patch>(json!({"id": "a", "query": "*"}));
    assert!(both.is_err());
    let neither = serde_json::from_value::<Patch>(json!({"set": {"a": 1}}));
    assert!(neither.is_err());
}

#[test]
fn a_compiled_patch_is_shared_across_threads() {
    let compiled = patch(json!({"id": "a", "inc": {"n": 1}}))
        .compile()
        .unwrap_or_else(|e| panic!("{e}"));
    // One document shared by every thread: each applies to its own O(1)
    // clone, and the original stays as it was.
    let original = fixtures::doc(&json!({"_id": "a", "n": 1}));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let patched = apply(original.clone(), &compiled, Semantics::ContentLake);
                assert_eq!(
                    patched.ok().map(|v| fixtures::json(&v)),
                    Some(json!({"_id": "a", "n": 2}))
                );
            });
        }
    });
    assert_eq!(fixtures::json(&original), json!({"_id": "a", "n": 1}));
}
