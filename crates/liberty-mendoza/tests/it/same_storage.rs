//! The differ's shortcut for subtrees both documents share (the same
//! storage, as after an edit by path copying): they are copied without
//! being hashed, and the patch still reconstructs the right document.

use liberty_mendoza::{DiffOptions, DiffStats, Patch, apply_patch, create_patch_with_stats};
use liberty_value::{Array, Value};
use proptest::prelude::*;

use crate::documents::value;
use crate::strategies::{Dice, edit, pair, sanity_pair, sibling_copy};

/// Diffs with and without the shortcut; asserts both patches reconstruct
/// `right`. Returns the stats with the shortcut, then without.
fn diff_both(left: &Value, right: &Value) -> Result<(Patch, DiffStats, DiffStats), String> {
    let run = |hash_shared| {
        let options = DiffOptions {
            hash_shared,
            ..DiffOptions::default()
        };
        let (patch, stats) =
            create_patch_with_stats(left, right, options).map_err(|e| e.to_string())?;
        let applied = apply_patch(left, &patch).map_err(|e| e.to_string())?;
        if !applied.same_as(right) {
            return Err(format!(
                "patch {} gives {} instead of {}",
                patch.to_json(),
                applied.to_json_string(),
                right.to_json_string()
            ));
        }
        Ok((patch, stats))
    };
    let (patch, shared) = run(false)?;
    let (_, hashed) = run(true)?;
    Ok((patch, shared, hashed))
}

/// A Portable Text body of `blocks` blocks.
fn body(blocks: usize) -> Value {
    let block = |i: usize| {
        value(&serde_json::json!({
            "_key": format!("b{i}"), "_type": "block", "style": "normal", "markDefs": [],
            "children": [{"_key": format!("s{i}"), "_type": "span", "marks": [], "text": format!("text {i}")}],
        }))
    };
    Value::Array((0..blocks).map(block).collect::<Array>())
}

/// `{"title", "body"}` and a copy with the text of one span edited.
fn edited_span(blocks: usize) -> (Value, Value) {
    let left = value(&serde_json::json!({"_type": "post", "title": "t"}));
    let mut left = left;
    if let Value::Object(root) = &mut left {
        root.insert("body", body(blocks));
    }
    let mut right = left.clone();
    let span = right
        .get_mut("body")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.get_mut(blocks / 2))
        .and_then(|block| block.get_mut("children"))
        .and_then(Value::as_array_mut)
        .and_then(|spans| spans.get_mut(0))
        .expect("the span exists");
    if let Value::Object(span) = span {
        span.insert("text", Value::from("edited"));
    }
    (left, right)
}

#[test]
fn an_edited_version_hashes_only_the_edited_path() {
    let (left, right) = edited_span(1000);
    let (patch, shared, hashed) = diff_both(&left, &right).expect("round-trips");
    // Root, title, type, body and the edited block and span on each side,
    // plus one opaque entry per untouched block: about the blocks, not
    // their contents (11 values each).
    assert!(
        shared.hashed < 2 * 1000 + 64,
        "hashed {} values with the shortcut",
        shared.hashed
    );
    assert!(hashed.hashed > 11 * 2 * 1000, "{}", hashed.hashed);
    // The search still walks the body array once per element.
    assert!(
        shared.work <= hashed.work,
        "{} vs {}",
        shared.work,
        hashed.work
    );
    assert!(
        patch.to_json().to_string().len() < 96,
        "{}",
        patch.to_json()
    );
}

#[test]
fn identical_storage_gives_an_empty_patch() {
    let (left, _) = edited_span(10);
    let (patch, shared, _) = diff_both(&left, &left.clone()).expect("round-trips");
    assert!(patch.is_empty());
    assert_eq!(shared.hashed, 2);
}

#[test]
fn shared_subtrees_moved_inserted_or_duplicated_round_trip() {
    let (left, _) = edited_span(40);
    let blocks = left.get("body").and_then(Value::as_array).expect("body");
    let mut right = left.clone();
    let items = right
        .get_mut("body")
        .and_then(Value::as_array_mut)
        .expect("body");
    // Remove three, insert a new one, duplicate one, move one far away.
    for _ in 0..3 {
        items.remove(5);
    }
    items
        .insert(10, value(&serde_json::json!({"_key": "new"})))
        .expect("in range");
    items.push(blocks.get(20).expect("block").clone());
    items
        .insert(0, blocks.get(39).expect("block").clone())
        .expect("in range");
    diff_both(&left, &right).expect("round-trips");
}

#[test]
fn a_field_copied_from_a_sibling_round_trips() {
    let (left, right) = sibling_copy();
    let (patch, _, _) = diff_both(&left, &right).expect("round-trips");
    // The shortcut copies `a` instead of writing the whole root: a
    // different patch from the one for the same documents parsed apart,
    // and an equally valid one.
    assert_ne!(
        patch.to_json(),
        serde_json::json!([0, {"a": [], "x": 2, "y": []}])
    );
    diff_both(&right, &left).expect("round-trips");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// Edited versions sharing storage with the original round-trip, with
    /// and without the shortcut, and the shortcut never hashes more.
    #[test]
    fn edited_versions_round_trip(
        (left, _) in prop_oneof![pair(), sanity_pair()],
        seed in any::<u64>(),
    ) {
        let left = value(&left);
        let right = edit(&left, &mut Dice(seed));
        let (_, shared, hashed) = diff_both(&left, &right).map_err(TestCaseError::fail)?;
        prop_assert!(shared.hashed <= hashed.hashed);
        let (_, back, _) = diff_both(&right, &left).map_err(TestCaseError::fail)?;
        prop_assert!(back.hashed <= hashed.hashed);
    }
}
