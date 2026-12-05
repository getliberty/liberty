//! `diff::` and `delta::` functions and their selectors. Written from
//! groq-js `evaluator/{selector,keyPath}.ts`, `functions/{diff,delta}.ts`
//! and `parser.ts` `SELECTOR_BUILDER`.

use liberty_groq::{Error, MemorySource, Mode, ValidationKind, Value, parse};
use serde_json::{Value as Json, json};

use crate::harness::{Run, eval};

fn eval_in(query: &str, mode: Mode, before: Option<Json>, after: Option<Json>) -> Json {
    let mut run = Run::default().mode(mode);
    run.cx.before = before.map(Value::from);
    run.cx.after = after.map(Value::from);
    run.eval(query, &MemorySource::default())
}

fn changed_any(before: &str, after: &str, selector: &str) -> Json {
    eval(&format!("diff::changedAny({before}, {after}, {selector})"))
}

fn changed_only(before: &str, after: &str, selector: &str) -> Json {
    eval(&format!("diff::changedOnly({before}, {after}, {selector})"))
}

fn rejected(query: &str) -> ValidationKind {
    match parse(query) {
        Err(Error::Validation { kind, .. }) => kind,
        other => panic!("{query}: expected a validation error, got {other:?}"),
    }
}

#[test]
fn changed_any_compares_the_selected_attributes() {
    assert_eq!(changed_any("{'a': 1}", "{'a': 2}", "a"), json!(true));
    assert_eq!(
        changed_any("{'a': 1}", "{'a': 1, 'b': 2}", "a"),
        json!(false)
    );
    assert_eq!(changed_any("{}", "{}", "a"), json!(false));
    assert_eq!(
        changed_any("{'a': {'b': 1}}", "{'a': {'b': 1}}", "a"),
        json!(false)
    );
    assert_eq!(
        changed_any("{'a': {'b': 1}}", "{'a': {'b': 2}}", "a.b"),
        json!(true)
    );
    assert_eq!(
        changed_any("{'a': {'b': 1, 'c': 1}}", "{'a': {'b': 1, 'c': 2}}", "a.b"),
        json!(false)
    );
    assert_eq!(changed_any("{'a': 1}", "{'a': 2}", "(b, a)"), json!(true));
    assert_eq!(changed_any("{'a': 1}", "{'a': 2}", "(b, c)"), json!(false));
    assert_eq!(
        changed_any("{'a': {'b': 1}}", "{'a': {'b': 2}}", "a.(c, b)"),
        json!(true)
    );
    assert_eq!(
        changed_any("{'a': {'b': 1}}", "{'a': {'b': 2}}", "(a).b"),
        json!(true)
    );
    assert_eq!(
        changed_any("{'a': {'b': 1}}", "{'a': {'b': 2}}", "a['b']"),
        json!(true)
    );
}

#[test]
fn changed_any_distinguishes_null_from_missing() {
    // groq-js `deepEqual(null, undefined)` is false.
    assert_eq!(changed_any("{'a': null}", "{}", "a"), json!(true));
    assert_eq!(changed_any("{'a': null}", "{'a': null}", "a"), json!(false));
}

#[test]
fn changed_any_over_arrays() {
    assert_eq!(
        changed_any("{'a': [1, 2]}", "{'a': [1, 2]}", "a[]"),
        json!(false)
    );
    assert_eq!(
        changed_any("{'a': [1, 2]}", "{'a': [2, 1]}", "a[]"),
        json!(true)
    );
    // A different number of selected paths is a change.
    assert_eq!(
        changed_any("{'a': [1, 2]}", "{'a': [1]}", "a[]"),
        json!(true)
    );
    assert_eq!(changed_any("{'a': [1]}", "{'a': 'x'}", "a[]"), json!(true));
    // Not an array on either side: nothing is selected.
    assert_eq!(changed_any("{'a': 1}", "{'a': 2}", "a[]"), json!(false));
    assert_eq!(
        changed_any("{'a': [1, 2]}", "{'a': [1, 3]}", "a[@ == 1]"),
        json!(false)
    );
    assert_eq!(
        changed_any("{'a': [1, 2]}", "{'a': [1, 3]}", "a[@ == 2]"),
        json!(true)
    );
    assert_eq!(
        changed_any(
            "{'a': [{'n': 1}, {'n': 2}]}",
            "{'a': [{'n': 1}, {'n': 3}]}",
            "a[].n"
        ),
        json!(true)
    );
    assert_eq!(
        changed_any(
            "{'a': [{'n': 1, 'v': 1}]}",
            "{'a': [{'n': 1, 'v': 2}]}",
            "a[].(n, v)"
        ),
        json!(true)
    );
    assert_eq!(
        changed_any(
            "{'a': [{'n': 1, 'v': 1}]}",
            "{'a': [{'n': 1, 'v': 2}]}",
            "a[].(n)"
        ),
        json!(false)
    );
}

#[test]
fn selector_filters_on_attributes() {
    let before = "{'a': [{'n': 'x', 'v': 1}, {'n': 'y', 'v': 1}]}";
    let after = "{'a': [{'n': 'x', 'v': 1}, {'n': 'y', 'v': 2}]}";
    for (selector, changed) in [
        ("a[n == 'x']", false),
        ("a[n == 'y']", true),
        ("a[n == 'y'].n", false),
    ] {
        assert_eq!(
            changed_any(before, after, selector),
            json!(changed),
            "{selector}"
        );
    }
}

#[test]
fn selector_filters_see_groq_js_scopes() {
    // `@` is the element, `^` the one-element array groq-js wraps it in, and
    // `^.^` the scope of the call (`selector.ts` Filter, `scope.ts`).
    assert_eq!(
        changed_any("{'a': [1]}", "{'a': [2]}", "a[@ == 1]"),
        json!(true)
    );
    assert_eq!(
        changed_any("{'a': [1]}", "{'a': [2]}", "a[^ == null]"),
        json!(false)
    );
    assert_eq!(
        changed_any("{'a': [1]}", "{'a': [2]}", "a[^.^ == null]"),
        json!(true)
    );
}

#[test]
fn changed_only_allows_changes_under_the_selection_only() {
    assert_eq!(
        changed_only("{'a': 1, 'b': 1}", "{'a': 2, 'b': 1}", "a"),
        json!(true)
    );
    assert_eq!(
        changed_only("{'a': 1, 'b': 1}", "{'a': 2, 'b': 2}", "a"),
        json!(false)
    );
    assert_eq!(changed_only("{'a': 1}", "{'a': 1}", "b"), json!(true));
    assert_eq!(
        changed_only("{'a': {'b': 1, 'c': 1}}", "{'a': {'b': 2, 'c': 1}}", "a.b"),
        json!(true)
    );
    assert_eq!(
        changed_only("{'a': {'b': 1, 'c': 1}}", "{'a': {'b': 2, 'c': 2}}", "a.b"),
        json!(false)
    );
    assert_eq!(
        changed_only("{'a': {'b': 1}}", "{'a': {'b': 2}}", "a"),
        json!(true)
    );
    assert_eq!(
        changed_only("{'a': [1, 2]}", "{'a': [1, 3]}", "a[]"),
        json!(true)
    );
    assert_eq!(
        changed_only("{'a': [1, 2]}", "{'a': [1, 2, 3]}", "a[]"),
        json!(false)
    );
    assert_eq!(changed_only("{'a': 1}", "{'b': 1}", "(a, b)"), json!(true));
    assert_eq!(changed_only("{'a': 1}", "'x'", "a"), json!(false));
}

#[test]
fn diff_arguments_are_any_expressions() {
    assert_eq!(
        changed_any("{'a': 1} + {'b': 1}", "{'a': 1, 'b': 2}", "b"),
        json!(true)
    );
    assert_eq!(changed_any("null", "null", "a"), json!(false));
    assert_eq!(changed_any("null", "{'a': 1}", "a"), json!(true));
}

#[test]
fn invalid_selectors_are_rejected() {
    for selector in [
        "foo + 1",
        "foo{bar}",
        "(foo + 1)",
        "(foo, foo + 1)",
        "foo.(foo + 1)",
        "foo[0]",
        "foo[-1]",
        "[foo + 1]",
        "'foo'",
        "123",
        "1 + 1 == 2",
        "@",
        "^.foo",
        "*",
        "$param",
        "foo->",
        "foo[0..1]",
        "foo | order(bar)",
        "!foo",
        "count(foo)",
    ] {
        let query = format!("diff::changedAny({{}}, {{}}, {selector})");
        assert_eq!(
            rejected(&query),
            ValidationKind::InvalidDiffSelector,
            "{query}"
        );
    }
}

#[test]
fn errors_inside_selector_calls_come_first() {
    assert_eq!(
        rejected("diff::changedAny({}, {}, nope(a))"),
        ValidationKind::UnknownFunction
    );
}

#[test]
fn delta_operation_reads_before_and_after() {
    let op = |before, after| eval_in("delta::operation()", Mode::Delta, before, after);
    assert_eq!(op(Some(json!({})), Some(json!({}))), json!("update"));
    assert_eq!(op(None, Some(json!({}))), json!("create"));
    assert_eq!(op(Some(json!({})), None), json!("delete"));
    assert_eq!(op(None, None), json!(null));
    // groq-js `delta::operation` exists in every mode.
    assert_eq!(eval("delta::operation()"), json!(null));
}

#[test]
fn delta_changed_functions_compare_before_and_after() {
    let run = |query: &str| {
        eval_in(
            query,
            Mode::Delta,
            Some(json!({"title": "a", "body": 1})),
            Some(json!({"title": "b", "body": 1})),
        )
    };
    assert_eq!(run("delta::changedAny(title)"), json!(true));
    assert_eq!(run("delta::changedAny(body)"), json!(false));
    assert_eq!(run("delta::changedOnly(title)"), json!(true));
    assert_eq!(run("delta::changedOnly(body)"), json!(false));
    assert_eq!(
        eval_in(
            "delta::changedAny(title)",
            Mode::Delta,
            None,
            Some(json!({"title": "a"}))
        ),
        json!(true)
    );
    assert_eq!(
        rejected("delta::changedAny(title)"),
        ValidationKind::FunctionNotInMode
    );
}
