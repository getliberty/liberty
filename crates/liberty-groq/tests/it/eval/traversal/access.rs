//! Attribute and element access, slices, filters, projections and the traversal algebra.

use serde_json::json;

use super::harness::library;
use crate::harness::{eval, eval_in};

#[test]
fn attribute_access_is_null_off_objects() {
    assert_eq!(eval("{'a': {'b': 1}}.a.b"), json!(1));
    assert_eq!(eval("{'a': 1}.b"), json!(null));
    assert_eq!(eval("{'a': 1}['a']"), json!(1));
    assert_eq!(eval("'text'.a"), json!(null));
    assert_eq!(eval("[{'a': 1}].a"), json!([1]));
    assert_eq!(eval("{'a': [{'b': 1}]}.a.b"), json!(null));
}

#[test]
fn element_access_wraps_negative_indices() {
    assert_eq!(eval("[1, 2, 3][0]"), json!(1));
    assert_eq!(eval("[1, 2, 3][-1]"), json!(3));
    assert_eq!(eval("[1, 2, 3][3]"), json!(null));
    assert_eq!(eval("[1, 2, 3][-4]"), json!(null));
    assert_eq!(eval("{'a': 1}[0]"), json!(null));
    assert_eq!(eval("[1, 2, 3][1 + 1]"), json!(3));
    assert_eq!(eval("[1, 2, 3][-(1)]"), json!(3));
    assert_eq!(eval("{'ab': 1}['a' + 'b']"), json!(1));
}

#[test]
fn slices_clamp_and_honour_inclusivity() {
    assert_eq!(eval("[1, 2, 3, 4, 5][1..3]"), json!([2, 3, 4]));
    assert_eq!(eval("[1, 2, 3, 4, 5][1...3]"), json!([2, 3]));
    assert_eq!(eval("[1, 2, 3, 4, 5][-2..-1]"), json!([4, 5]));
    assert_eq!(eval("[1, 2, 3, 4, 5][-2...-1]"), json!([4]));
    assert_eq!(eval("[1, 2, 3, 4, 5][3..1]"), json!([]));
    assert_eq!(eval("[1, 2, 3, 4, 5][0..10]"), json!([1, 2, 3, 4, 5]));
    assert_eq!(eval("[1, 2, 3, 4, 5][-10..1]"), json!([1, 2]));
    assert_eq!(eval("{'a': 1}[0..1]"), json!(null));
}

#[test]
fn filters_keep_exactly_true() {
    assert_eq!(eval("[1, 2, 3][@ > 1]"), json!([2, 3]));
    assert_eq!(eval("[true, 1, 'x', null, false][@]"), json!([true]));
    assert_eq!(eval("{'a': 1}[@ > 0]"), json!(null));
    assert_eq!(eval("[1, 2][null]"), json!([]));
    // `[1][0]` is not a restricted constant (groq-js `constantEvaluate.ts`
    // accepts no arrays), so the bracket filters on the value 1.
    assert_eq!(eval("[1, 2, 3][[1][0]]"), json!([]));
}

#[test]
fn array_coercion_and_projection() {
    assert_eq!(eval("[1, 2][]"), json!([1, 2]));
    assert_eq!(eval("{'a': 1}[]"), json!(null));
    assert_eq!(eval("{'a': 1, 'b': 2}{a}"), json!({"a": 1}));
    assert_eq!(eval("[{'a': 1}, {'a': 2}]{a}"), json!([{"a": 1}, {"a": 2}]));
    assert_eq!(eval("[1, {'a': 1}]{a}"), json!([null, {"a": 1}]));
    assert_eq!(eval("1{a}"), json!(null));
}

#[test]
fn traversal_algebra_shapes() {
    let nested = "{'a': [{'b': [{'c': 1}, {'c': 2}]}, {'b': [{'c': 3}]}]}";
    assert_eq!(eval(&format!("{nested}.a[].b[].c")), json!([1, 2, 3]));
    assert_eq!(eval(&format!("{nested}.a[].b.c")), json!([null, null]));
    assert_eq!(eval(&format!("{nested}.a[0].b[1].c")), json!(2));
    assert_eq!(eval(&format!("{nested}.a[0].b[].c")), json!([1, 2]));
    assert_eq!(
        eval(&format!("{nested}.a[].b[0]")),
        json!([{"c": 1}, {"c": 3}])
    );
    assert_eq!(eval(&format!("{nested}.a[]{{b}}[1].b[0].c")), json!(3));
    assert_eq!(eval("[[1, 2], [3]][][0]"), json!([1, 2]));
    let docs = library();
    assert_eq!(
        eval_in("*[_type == 'author']{name}[0]", &docs),
        json!({"name": "Ann"})
    );
    assert_eq!(
        eval_in("*[_type == 'author'].name", &docs),
        json!(["Ann", "Bob"])
    );
    assert_eq!(eval_in("*[0]._id", &docs), json!("a1"));
    assert_eq!(eval_in("*[-1]._id", &docs), json!("b3"));
    assert_eq!(eval_in("*[1..2]._id", &docs), json!(["a2", "b1"]));
    assert_eq!(eval_in("*[-2..-1]._id", &docs), json!(["b2", "b3"]));
    assert_eq!(eval_in("*[_type == 'book'][1]._id", &docs), json!("b2"));
}
