//! `anywhere(e)` selectors in `diff::`: every object, at any depth, where `e`
//! is `true`. Written from groq-js `parser.ts` `SELECTOR_BUILDER.func_call`
//! and `evaluator/selector.ts` `anywhere`.

use liberty_groq::{Error, ValidationKind, parse};
use serde_json::{Value as Json, json};

use crate::harness::eval;

fn changed_any(before: &str, after: &str, selector: &str) -> Json {
    eval(&format!("diff::changedAny({before}, {after}, {selector})"))
}

fn changed_only(before: &str, after: &str, selector: &str) -> Json {
    eval(&format!("diff::changedOnly({before}, {after}, {selector})"))
}

const FOO: &str = "anywhere(_type == 'foo')";

#[test]
fn anywhere_selects_matching_objects_at_any_depth() {
    let before = "{'a': {'b': {'_type': 'foo', 'v': 1}}, 'c': 1}";
    assert_eq!(
        changed_any(
            before,
            "{'a': {'b': {'_type': 'foo', 'v': 2}}, 'c': 1}",
            FOO
        ),
        json!(true)
    );
    // Changes outside the matching objects are not selected.
    assert_eq!(
        changed_any(
            before,
            "{'a': {'b': {'_type': 'foo', 'v': 1}}, 'c': 2}",
            FOO
        ),
        json!(false)
    );
    // The root object itself is tested too.
    assert_eq!(
        changed_any("{'_type': 'foo', 'v': 1}", "{'_type': 'foo', 'v': 2}", FOO),
        json!(true)
    );
    // An object that stops matching changes the number of selected paths.
    assert_eq!(
        changed_any(
            before,
            "{'a': {'b': {'_type': 'bar', 'v': 1}}, 'c': 1}",
            FOO
        ),
        json!(true)
    );
    assert_eq!(changed_any("{}", "{}", FOO), json!(false));
}

#[test]
fn anywhere_walks_into_array_elements() {
    let before = "{'items': [{'_type': 'foo', 'v': 1}, {'_type': 'bar', 'v': 1}]}";
    assert_eq!(
        changed_any(
            before,
            "{'items': [{'_type': 'foo', 'v': 2}, {'_type': 'bar', 'v': 1}]}",
            FOO
        ),
        json!(true)
    );
    assert_eq!(
        changed_any(
            before,
            "{'items': [{'_type': 'foo', 'v': 1}, {'_type': 'bar', 'v': 2}]}",
            FOO
        ),
        json!(false)
    );
    // Nested arrays, and scalars inside arrays, are walked and skipped.
    assert_eq!(
        changed_any(
            "{'m': [[{'_type': 'foo', 'v': 1}], 3]}",
            "{'m': [[{'_type': 'foo', 'v': 2}], 3]}",
            FOO
        ),
        json!(true)
    );
}

#[test]
fn anywhere_keeps_only_true_results() {
    let (before, after) = ("{'a': {'v': 1}}", "{'a': {'v': 2}}");
    assert_eq!(changed_any(before, after, "anywhere(true)"), json!(true));
    assert_eq!(changed_any(before, after, "anywhere(1)"), json!(false));
    assert_eq!(changed_any(before, after, "anywhere(null)"), json!(false));
}

#[test]
fn anywhere_composes_with_other_selectors() {
    let before = "{'a': {'_type': 'foo', 'v': 1, 'w': [1, 2]}}";
    let after = "{'a': {'_type': 'foo', 'v': 2, 'w': [1, 2]}}";
    assert_eq!(changed_any(before, after, &format!("{FOO}.v")), json!(true));
    assert_eq!(
        changed_any(before, after, &format!("{FOO}.w")),
        json!(false)
    );
    assert_eq!(
        changed_any(before, after, &format!("{FOO}.w[]")),
        json!(false)
    );
    assert_eq!(
        changed_any(before, after, &format!("{FOO}.(w, v)")),
        json!(true)
    );
    assert_eq!(
        changed_any(before, after, &format!("(x, {FOO}.w)")),
        json!(false)
    );
    // Inside a nested tuple the walk starts at the nested value.
    assert_eq!(
        changed_any(
            "{'a': {'b': {'_type': 'foo', 'v': 1}}}",
            "{'a': {'b': {'_type': 'foo', 'v': 2}}}",
            &format!("a.(x, {FOO})")
        ),
        json!(true)
    );
}

#[test]
fn changed_only_accepts_changes_inside_matching_objects() {
    let before = "{'a': {'_type': 'foo', 'v': 1}, 'b': 1}";
    assert_eq!(
        changed_only(before, "{'a': {'_type': 'foo', 'v': 2}, 'b': 1}", FOO),
        json!(true)
    );
    assert_eq!(
        changed_only(before, "{'a': {'_type': 'foo', 'v': 2}, 'b': 2}", FOO),
        json!(false)
    );
}

#[test]
fn anywhere_predicates_see_the_call_scope_as_parent() {
    // groq-js evaluates each object in a hidden scope: `@` is the object and
    // `^` the scope of the call, at every depth.
    let query = |predicate: &str| {
        format!(
            "{{'v': 1}}{{'r': diff::changedAny({{'a': {{'b': {{'w': 1}}}}}}, \
             {{'a': {{'b': {{'w': 2}}}}}}, anywhere({predicate}))}}.r"
        )
    };
    assert_eq!(eval(&query("^.v == 1 && defined(w)")), json!(true));
    assert_eq!(eval(&query("v == 1")), json!(false));
}

#[test]
fn anywhere_is_not_a_nested_selector() {
    // groq-js: "Unexpected result parsing nested selector: SelectorFuncCall".
    for selector in [format!("a.({FOO})"), format!("a.(({FOO}))")] {
        let query = format!("diff::changedAny({{}}, {{}}, {selector})");
        match parse(&query) {
            Err(Error::Validation { kind, .. }) => {
                assert_eq!(kind, ValidationKind::InvalidDiffSelector, "{query}");
            }
            other => panic!("{query}: expected a validation error, got {other:?}"),
        }
    }
}

#[test]
fn anywhere_errors_come_from_the_call() {
    match parse("diff::changedAny({}, {}, anywhere(a, b))") {
        Err(Error::Validation {
            kind: ValidationKind::Arity { got: 2, .. },
            ..
        }) => {}
        other => panic!("expected an arity error, got {other:?}"),
    }
}

/// A document with a matching object at the top and one inside an array.
const BEFORE: &str =
    "{'a': {'_type': 'x', 'v': 1}, 'list': [{'_type': 'x', 'v': 2}, {'_type': 'y', 'v': 3}]}";

#[test]
fn anywhere_selects_matches_inside_arrays_only_when_they_match() {
    let selector = "anywhere(_type == 'x')";
    assert_eq!(changed_any(BEFORE, BEFORE, selector), json!(false));
    // A matching object inside an array changed.
    let inner =
        "{'a': {'_type': 'x', 'v': 1}, 'list': [{'_type': 'x', 'v': 9}, {'_type': 'y', 'v': 3}]}";
    assert_eq!(changed_any(BEFORE, inner, selector), json!(true));
    // Only an object the predicate rejects changed.
    let other =
        "{'a': {'_type': 'x', 'v': 1}, 'list': [{'_type': 'x', 'v': 2}, {'_type': 'y', 'v': 9}]}";
    assert_eq!(changed_any(BEFORE, other, selector), json!(false));
}

#[test]
fn changed_only_with_an_attribute_under_each_match() {
    // `anywhere(…).v` selects `v` under each match: changing `a.v` is a
    // change of the selection only.
    let after =
        "{'a': {'_type': 'x', 'v': 5}, 'list': [{'_type': 'x', 'v': 2}, {'_type': 'y', 'v': 3}]}";
    assert_eq!(
        changed_only(BEFORE, after, "anywhere(_type == 'x').v"),
        json!(true)
    );
    // Changing an unselected attribute of a match is not.
    let after = "{'a': {'_type': 'x', 'v': 1, 'w': 1}, 'list': [{'_type': 'x', 'v': 2}, {'_type': 'y', 'v': 3}]}";
    assert_eq!(
        changed_only(BEFORE, after, "anywhere(_type == 'x').v"),
        json!(false)
    );
}

#[test]
fn anywhere_reads_the_outer_element_through_caret_and_skips_non_objects() {
    assert_eq!(
        eval("[{'t': 'x'}]{'r': diff::changedAny({'k': 'x'}, {'k': 'y'}, anywhere(k == ^.t))}"),
        json!([{"r": true}])
    );
    // Non-objects are never selected, the root included.
    assert_eq!(
        changed_any("[1, 2]", "[1, 3]", "anywhere(true)"),
        json!(false)
    );
}
