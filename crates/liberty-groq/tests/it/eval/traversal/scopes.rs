//! Scopes, dereference, bracket classification and tuples.

use liberty_groq::{Error, RuntimeKind, ValidationKind, parse};
use serde_json::json;

use super::harness::{eval_params, library, validation_kind};
use crate::harness::{eval_in, rejected};

#[test]
fn everything_is_visible_at_any_depth() {
    let docs = library();
    assert_eq!(
        eval_in("*[_id == 'b1']{'first': *[0]._id}", &docs),
        json!([{"first": "a1"}])
    );
}

#[test]
fn parent_scopes_follow_filters_and_projections() {
    let docs = library();
    assert_eq!(
        eval_in(
            "*[_type == 'author']{name, 'books': *[_type == 'book' && author._ref == ^._id].title}",
            &docs
        ),
        json!([
            {"name": "Ann", "books": ["One", "Two"]},
            {"name": "Bob", "books": ["Three"]}
        ])
    );
    // `^.^` from a projection nested in a projection reaches the root
    // scope (null here); one more level is past the root: null too.
    assert_eq!(
        eval_in(
            "*[_id == 'a1']{'x': *[_id == 'a2']{'p': ^._id, 'pp': ^.^, 'ppp': ^.^.^}}",
            &docs
        ),
        json!([{"x": [{"p": "a1", "pp": null, "ppp": null}]}])
    );
    // Map and FlatMap scopes are hidden (groq-js `scope.ts` `createHidden`):
    // `^` inside `tags[].v[…]` is the document, not the tag.
    assert_eq!(
        eval_in("*[_id == 'b1']{'x': tags[].v[@ == ^.k]}", &docs),
        json!([{"x": [2, 2]}])
    );
}

#[test]
fn dereference_resolves_refs_through_the_source() {
    let docs = library();
    assert_eq!(
        eval_in("*[_id == 'b1'][0].author->name", &docs),
        json!("Ann")
    );
    assert_eq!(
        eval_in("*[_id == 'b1'][0].author->", &docs),
        json!({"_id": "a1", "_type": "author", "name": "Ann"})
    );
    assert_eq!(
        eval_in("*[_type == 'book'].author->name", &docs),
        json!(["Ann", "Ann", "Bob"])
    );
    assert_eq!(eval_in("*[_id == 'b2'][0].lost->", &docs), json!(null));
    assert_eq!(eval_in("*[_id == 'b2'][0].lost->name", &docs), json!(null));
    assert_eq!(eval_in("*[_id == 'b2'][0].plain->", &docs), json!(null));
    assert_eq!(eval_in("'a1'->", &docs), json!(null));
    assert_eq!(eval_in("{'_ref': 1}->", &docs), json!(null));
    assert_eq!(
        eval_in("*[author->name == 'Ann']._id", &docs),
        json!(["b1", "b2"])
    );
}

#[test]
fn bracket_classification_errors_at_parse() {
    assert_eq!(
        rejected("[1, 2, 3][1.5]").0,
        ValidationKind::NonIntegerIndex
    );
    assert_eq!(
        rejected("[1, 2][0.5..1]").0,
        ValidationKind::NonIntegerSlice
    );
    assert_eq!(
        rejected("[1, 2][0..1.5]").0,
        ValidationKind::NonIntegerSlice
    );
    assert_eq!(rejected("[1, 2][a..1]").0, ValidationKind::NonConstantSlice);
    assert_eq!(
        rejected("[1, 2]['a'..1]").0,
        ValidationKind::NonConstantSlice
    );
}

#[test]
fn parameter_brackets_are_classified_once_bound() {
    let list = "[{'a': 1}, {'a': 2}]";
    let query = format!("{list}[$p].a");
    assert_eq!(eval_params(&query, json!({"p": 0})).ok(), Some(json!(1)));
    assert_eq!(eval_params(&query, json!({"p": -1})).ok(), Some(json!(2)));
    assert_eq!(
        eval_params(&query, json!({"p": true})).ok(),
        Some(json!([1, 2]))
    );
    assert_eq!(
        eval_params(&query, json!({"p": "a"})).ok(),
        Some(json!([null, null]))
    );
    assert_eq!(
        eval_params("{'k': 5}[$p]", json!({"p": "k"})).ok(),
        Some(json!(5))
    );
    assert_eq!(
        eval_params("[10, 20, 30][$p + 1]", json!({"p": 1})).ok(),
        Some(json!(30))
    );
    assert_eq!(
        validation_kind(eval_params(&query, json!({"p": 1.5}))),
        ValidationKind::NonIntegerIndex
    );
    let slice = "[1, 2, 3][$from..$to]";
    assert_eq!(
        eval_params(slice, json!({"from": 0, "to": 1})).ok(),
        Some(json!([1, 2]))
    );
    assert_eq!(
        validation_kind(eval_params(slice, json!({"from": 0.5, "to": 1}))),
        ValidationKind::NonIntegerSlice
    );
    assert_eq!(
        validation_kind(eval_params(slice, json!({"from": "a", "to": 1}))),
        ValidationKind::NonConstantSlice
    );
    // Two parameter brackets in one chain, one of them nested in a filter.
    assert_eq!(
        eval_params("[[1, 2], [3, 4]][$i][$j]", json!({"i": 1, "j": 0})).ok(),
        Some(json!(3))
    );
    assert_eq!(
        eval_params("[[1, 2], [3, 4]][@[$j] > 1]", json!({"j": 0})).ok(),
        Some(json!([[3, 4]]))
    );
}

#[test]
fn tuples_fail_only_when_evaluated() {
    assert!(matches!(
        eval_params("(1, 2)", json!({})),
        Err(Error::Runtime {
            kind: RuntimeKind::TupleValue,
            ..
        })
    ));
    assert_eq!(
        eval_params("false && (1, 2)", json!({})).ok(),
        Some(json!(false))
    );
    assert!(parse("a.(b)").is_ok());
    assert!(matches!(
        eval_params("a.(b)", json!({})),
        Err(Error::Runtime {
            kind: RuntimeKind::TupleValue,
            ..
        })
    ));
}
