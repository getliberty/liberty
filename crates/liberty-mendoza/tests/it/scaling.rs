//! The differ's work grows linearly with the input: every `create_patch`
//! call runs under a work budget of `WORK_PER_VALUE` units per value of the
//! two documents, and these tests check the counted work on the shapes that
//! used to blow up (8x the input must cost at most 10x the work):
//!
//! - repeated values (every span has `_type: "span"`), Portable Text edits;
//! - unkeyed objects that each differ in one field (edited references);
//! - unkeyed nested arrays with every leaf changed, where candidates
//!   multiplied at every level;
//! - one object with thousands of equal fields, and rows of equal fields,
//!   where finding a same-key alias scanned all equal fields.
//!
//! Each test also runs with the budget lifted (`DiffOptions::unbounded`) and
//! states what the work would be without it, so the counter is shown to
//! see the blow-up where the budget is what prevents it.
//!
//! The budget tests then make the budget run out at every point of a diff
//! (every total from 0 to the full work) and check the patch still
//! round-trips. (The nesting limit: `depth.rs`; shared subtrees:
//! `same_storage.rs`.)

use liberty_mendoza::{DiffOptions, DiffStats};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

use crate::documents::{apply, diff_with_stats};
use crate::strategies::{pair, sanity_pair};

type Shape = fn(usize) -> (Value, Value);

fn portable_text(blocks: usize) -> (Value, Value) {
    let body: Vec<Value> = (0..blocks)
        .map(|i| {
            json!({
                "_key": format!("b{i}"), "_type": "block", "style": "normal", "markDefs": [],
                "children": [
                    {"_key": format!("s{i}"), "_type": "span", "marks": [], "text": "same text"},
                    {"_key": format!("t{i}"), "_type": "span", "marks": [], "text": format!("text {i}")},
                ],
            })
        })
        .collect();
    let left = json!({"_type": "post", "body": body});
    let mut right = left.clone();
    right["body"][blocks / 2]["children"][1]["text"] = json!("edited");
    (left, right)
}

fn repeated_values(len: usize) -> (Value, Value) {
    let left = json!({"items": vec![json!({"_type": "x", "v": null}); len]});
    let mut right = left.clone();
    if let Some(items) = right["items"].as_array_mut() {
        items.insert(len / 2, json!({"_type": "y"}));
    }
    (left, right)
}

/// Unkeyed references, every one retargeted.
fn edited_references(len: usize) -> (Value, Value) {
    let refs = |tag: &str| -> Vec<Value> {
        (0..len)
            .map(|i| json!({"_type": "reference", "_ref": format!("{tag}-{i}")}))
            .collect()
    };
    (json!({"refs": refs("old")}), json!({"refs": refs("new")}))
}

/// Unkeyed arrays nested `depth` deep with fan-out 8; every leaf changed.
/// One more level is 8x the input.
fn nested_arrays(depth: usize) -> (Value, Value) {
    fn node(depth: usize, path: &str, tag: &str) -> Value {
        if depth == 0 {
            return json!({"t": "x", "v": format!("{tag}{path}")});
        }
        let sub: Vec<Value> = (0..8)
            .map(|i| node(depth - 1, &format!("{path}.{i}"), tag))
            .collect();
        json!({"t": "x", "sub": sub})
    }
    (node(depth, "", "old"), node(depth, "", "new"))
}

/// One object with `len` fields that are all `true`, plus one added field.
fn equal_fields(len: usize) -> (Value, Value) {
    let left: Map<String, Value> = (0..len).map(|i| (format!("f{i}"), json!(true))).collect();
    let mut right = left.clone();
    right.insert("added".to_owned(), json!(true));
    (Value::Object(left), Value::Object(right))
}

/// 20 rows of `fields` fields that are all 0; one field per row set to 1.
fn equal_rows(fields: usize) -> (Value, Value) {
    let row = |changed: Option<usize>| -> Value {
        let map: Map<String, Value> = (0..fields)
            .map(|i| (format!("a{i}"), json!(u8::from(Some(i) == changed))))
            .collect();
        Value::Object(map)
    };
    let left: Vec<Value> = (0..20).map(|_| row(None)).collect();
    let right: Vec<Value> = (0..20).map(|r| row(Some(r * 7 % fields))).collect();
    (json!({"rows": left}), json!({"rows": right}))
}

fn stats(shape: Shape, n: usize, options: DiffOptions) -> DiffStats {
    let (left, right) = shape(n);
    let (patch, stats) = diff_with_stats(&left, &right, options).expect("shallow documents diff");
    assert_eq!(apply(&left, &patch).as_ref(), Ok(&right), "round trip");
    stats
}

/// Counted work at `n` and `8n`: (bounded small, bounded large, unbounded
/// small, unbounded large).
fn works(shape: Shape, n: usize, large: usize) -> [u64; 4] {
    let bounded = DiffOptions::default();
    let unbounded = DiffOptions {
        unbounded: true,
        ..DiffOptions::default()
    };
    [
        stats(shape, n, bounded).work,
        stats(shape, large, bounded).work,
        stats(shape, n, unbounded).work,
        stats(shape, large, unbounded).work,
    ]
}

fn assert_linear(shape: Shape, n: usize, large: usize, unbounded_blows_up: bool) {
    let [small, big, free_small, free_big] = works(shape, n, large);
    assert!(
        big <= small.max(1) * 10,
        "8x input did over 10x the work ({small} -> {big})"
    );
    if unbounded_blows_up {
        assert!(
            free_big > free_small.max(1) * 10,
            "without the budget this shape should do over 10x the work ({free_small} -> {free_big})"
        );
    } else {
        assert!(
            free_big <= free_small.max(1) * 10,
            "linear even without the budget ({free_small} -> {free_big})"
        );
    }
}

#[test]
fn portable_text_span_edit_work_is_linear() {
    assert_linear(portable_text, 500, 4000, false);
}

#[test]
fn arrays_of_identical_elements_work_is_linear() {
    assert_linear(repeated_values, 500, 4000, false);
}

#[test]
fn arrays_of_edited_references_work_is_linear() {
    assert_linear(edited_references, 500, 4000, false);
}

#[test]
fn nested_unkeyed_arrays_work_is_linear() {
    assert_linear(nested_arrays, 2, 3, true);
}

#[test]
fn objects_of_equal_fields_work_is_linear() {
    assert_linear(equal_fields, 2000, 16_000, false);
}

#[test]
fn rows_of_equal_fields_work_is_linear() {
    assert_linear(equal_rows, 50, 400, false);
}

#[test]
fn an_exhausted_budget_still_yields_a_valid_patch() {
    // `stats` asserts the patch round-trips.
    let stats = stats(nested_arrays, 3, DiffOptions::default());
    assert!(stats.exhausted, "this shape exhausts the budget: {stats:?}");
    assert!(stats.budget.is_some_and(|budget| stats.work <= budget));
}

/// Long strings with an edit in the middle: comparing them costs one unit
/// per 64 bytes.
fn long_strings(len: usize) -> (Value, Value) {
    let text = |middle: &str| format!("{}{middle}{}", "a".repeat(len), "b".repeat(len));
    let left: Vec<Value> = (0..4).map(|i| json!(text(&format!("old {i}")))).collect();
    let right: Vec<Value> = (0..4).map(|i| json!(text(&format!("new {i}")))).collect();
    (json!({"texts": left}), json!({"texts": right}))
}

/// Diffs `left` into `right` under every total budget from 0 to the work
/// the full search takes (in `steps` steps at most), asserting each patch
/// round-trips. Returns the full work.
fn sweep_budgets(left: &Value, right: &Value, steps: u64) -> Result<u64, String> {
    let unbounded = DiffOptions {
        unbounded: true,
        ..DiffOptions::default()
    };
    let (_, full) = diff_with_stats(left, right, unbounded).map_err(|e| e.to_string())?;
    let step = (full.work / steps).max(1);
    for budget in (0..=full.work).step_by(usize::try_from(step).map_err(|e| e.to_string())?) {
        let options = DiffOptions {
            budget: Some(budget),
            ..DiffOptions::default()
        };
        let (patch, stats) = diff_with_stats(left, right, options).map_err(|e| e.to_string())?;
        if stats.work > budget {
            return Err(format!("work {} over budget {budget}", stats.work));
        }
        if apply(left, &patch).as_ref() != Ok(right) {
            return Err(format!(
                "budget {budget}: patch {} does not round-trip",
                patch.to_json()
            ));
        }
    }
    Ok(full.work)
}

/// The budget runs out at every charge of these shapes. Which shape
/// reaches which early exit (checked by logging each exit):
///
/// - `Differ::reconstruct`, the per-request charge: all five shapes;
/// - `object_candidates`, the per-lookup charge: all five; its
///   per-candidate charge: all but wide objects;
/// - `reconstruct_object`, the alias/merge/assemble pre-charge: all five
///   (wide objects mostly here: one object, many fields);
/// - `reconstruct_array`, its pre-charge: all but wide objects;
/// - `reconstruct_string`, the per-64-bytes charge: long strings, nested
///   arrays, edited references and keyed arrays (span text).
#[test]
fn every_exhaustion_point_yields_a_valid_patch() {
    let shapes: [(&str, Shape, usize); 5] = [
        ("nested unkeyed arrays", nested_arrays, 1),
        ("wide objects", equal_fields, 40),
        ("edited references", edited_references, 6),
        ("keyed arrays", portable_text, 6),
        ("long strings", long_strings, 300),
    ];
    for (name, shape, n) in shapes {
        let (left, right) = shape(n);
        let work = sweep_budgets(&left, &right, u64::MAX).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(work > 0, "{name}: the full search does some work");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Arbitrary and Sanity-like pairs round-trip whenever the budget runs
    /// out (up to 32 budgets per pair, from 0 to the full work).
    #[test]
    fn any_budget_yields_a_valid_patch((left, right) in prop_oneof![pair(), sanity_pair()]) {
        if let Err(message) = sweep_budgets(&left, &right, 32) {
            prop_assert!(false, "{}", message);
        }
    }
}
