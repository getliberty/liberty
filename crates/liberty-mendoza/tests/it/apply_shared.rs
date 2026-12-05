//! `apply_patch` shares untouched subtrees with the left document instead
//! of copying them. It must give exactly what the independent reference
//! applier gives (`reference/`: the copy-everything interpreter), field
//! order included, also when one left value is used twice, or used whole
//! and also entered; and what it did not rebuild must be the left
//! document's own storage.

use liberty_mendoza::{Op, Patch, apply_patch};
use liberty_value::Value as Doc;
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::conformance::{go_cases, js_cases};
use crate::documents::{diff, json, normal, value};
use crate::reference;
use crate::strategies::{json as any_json, pair, sanity_pair, wire_patch};

/// Applies `patch` and returns the result, after asserting that the
/// reference agrees.
fn both(left: &Value, patch: &Patch) -> Result<Value, liberty_mendoza::Error> {
    agrees(left, patch);
    apply_patch(&value(left), patch).map(|right| json(&right))
}

/// Asserts that `apply_patch` and the reference give the same result,
/// serialized (so field order counts), or the same error.
fn agrees(left: &Value, patch: &Patch) {
    let shared = apply_patch(&value(left), patch).map(|right| json(&right).to_string());
    let expected = reference::apply_patch(left, patch).map(|right| normal(&right).to_string());
    assert_eq!(shared, expected, "shared vs reference: {left} {patch:?}");
}

/// The value at `path` (field names and element indices) in `doc`.
fn at<'d>(doc: &'d Doc, path: &[&str]) -> &'d Doc {
    path.iter().fold(doc, |node, step| match node {
        Doc::Object(object) => object.get(step).expect("field on path"),
        Doc::Array(items) => items
            .get(step.parse().expect("index on path"))
            .expect("element on path"),
        _ => panic!("path enters a scalar"),
    })
}

#[test]
fn a_slice_used_twice_is_copied_once() {
    let left = json!({"a": [{"x": 1}, {"y": 2}]});
    let patch = Patch::from(vec![
        Op::PushFieldBlank(0),
        Op::ArrayAppendSlice { left: 0, right: 2 },
        Op::ArrayAppendSlice { left: 0, right: 1 },
        Op::ReturnIntoObjectSameKeyPop,
    ]);
    assert_eq!(
        both(&left, &patch),
        Ok(json!({"a": [{"x": 1}, {"y": 2}, {"x": 1}]}))
    );
}

#[test]
fn a_value_used_whole_and_entered_stays_intact() {
    let left = json!({"a": {"b": [1, 2]}});
    let patch = Patch::from(vec![
        Op::PushFieldCopy(0),
        Op::ReturnIntoObjectPop("c".into()),
        Op::PushField(0),
        Op::PushFieldCopy(0),
        Op::ReturnIntoObjectPop("d".into()),
        Op::Pop,
    ]);
    let expected = json!({"a": {"b": [1, 2]}, "c": {"b": [1, 2]}, "d": [1, 2]});
    assert_eq!(both(&left, &patch), Ok(expected));
}

#[test]
fn an_element_of_a_moved_run_can_still_be_entered() {
    let left = json!({"a": [1, {"b": 2}, 3]});
    let patch = Patch::from(vec![
        Op::PushFieldBlank(0),
        Op::ArrayAppendSlice { left: 0, right: 3 },
        Op::PushElementCopy(1),
        Op::ReturnIntoArrayPop,
        Op::ReturnIntoObjectSameKeyPop,
    ]);
    let expected = json!({"a": [1, {"b": 2}, 3, {"b": 2}]});
    assert_eq!(both(&left, &patch), Ok(expected));
}

#[test]
fn an_empty_patch_returns_the_document_itself() {
    let left = value(&json!({"a": [1, {"b": "c"}]}));
    let right = apply_patch(&left, &Patch::from(Vec::new())).expect("applies");
    assert!(right.ptr_eq(&left));
}

#[test]
fn untouched_subtrees_are_the_left_documents_own() {
    let left = value(&json!({
        "title": "old",
        "cast": [{"name": "Eve"}, {"name": "Wall-E"}],
        "body": [{"children": [{"text": "a"}]}, {"children": [{"text": "b"}]}],
    }));
    let mut edited = left.clone();
    if let Doc::Object(root) = &mut edited {
        root.insert("title", Doc::from("new"));
    }
    let patch = liberty_mendoza::create_patch(&left, &edited).expect("diffs");
    let right = apply_patch(&left, &patch).expect("applies");
    assert!(right.same_as(&edited));
    assert!(at(&right, &["cast"]).ptr_eq(at(&left, &["cast"])));
    assert!(at(&right, &["body"]).ptr_eq(at(&left, &["body"])));
}

#[test]
fn applying_matches_reference_on_all_fixtures() {
    for case in go_cases() {
        for (left, wire) in [(&case.left, &case.patch), (&case.right, &case.reverse)] {
            let patch = Patch::from_json(wire).expect("Go patch decodes");
            agrees(left, &patch);
        }
        agrees(
            &case.left,
            &diff(&case.left, &case.right).expect("shallow documents diff"),
        );
    }
    for case in js_cases() {
        if let Ok(patch) = Patch::from_json(&case.patch) {
            agrees(&case.left, &patch);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn applying_matches_reference_on_created_patches((left, right) in pair()) {
        let patch = diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(both(&left, &patch), Ok(right));
    }

    #[test]
    fn applying_matches_reference_on_arbitrary_patches(left in any_json(), wire in wire_patch()) {
        if let Ok(patch) = Patch::from_json(&wire) {
            agrees(&left, &patch);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn applying_matches_reference_on_sanity_edits((left, right) in sanity_pair()) {
        let patch = diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(both(&left, &patch), Ok(right));
    }
}
