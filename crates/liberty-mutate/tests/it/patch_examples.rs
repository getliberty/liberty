//! `test/patchExamples/*` of `@sanity/mutator`, run like its `patch.test.ts`
//! under [`Semantics::MutatorJs`]. Each result must equal the upstream
//! `after` and, serialized (key order included), what the original returned
//! when the fixture was recorded (`actual`).

use liberty_mutate::{Patch, Semantics, apply_patches};
use serde_json::{Value, json};

use crate::fixtures::{assert_all_pass, check_outcome, doc, json, load};

/// Runs one example; `Err` describes a mismatch.
fn run(example: &Value) -> Result<(), String> {
    let patched = patch(example)?;
    if patched != example["after"] {
        return Err(format!("got {patched}, expected {}", example["after"]));
    }
    check_outcome(Ok(patched), &example["actual"])
}

fn patch(example: &Value) -> Result<Value, String> {
    let mut before = example["before"].clone();
    before["_id"] = json!("a");
    let raw_patches = match &example["patch"] {
        Value::Array(list) => list.clone(),
        single => vec![single.clone()],
    };
    let patches = raw_patches
        .into_iter()
        .map(|mut p| {
            p["id"] = json!("a");
            serde_json::from_value::<Patch>(p).map_err(|e| format!("patch does not parse: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut patched = apply_patches(&doc(&before), &patches, Semantics::MutatorJs)
        .map(|patched| json(&patched))
        .map_err(|e| format!("{:?} error: {e}", e.class()))?;
    if let Value::Object(map) = &mut patched {
        map.shift_remove("_id");
    }
    Ok(patched)
}

fn suite(kind: &str) {
    let all = load("patch_examples.json");
    let examples = all[kind]
        .as_array()
        .cloned()
        .expect("the fixture holds an array");
    assert!(!examples.is_empty(), "no {kind} examples");
    let failures: Vec<String> = examples
        .iter()
        .filter_map(|e| run(e).err().map(|err| format!("{}: {err}", e["name"])))
        .collect();
    assert_all_pass(kind, examples.len(), &failures);
}

#[test]
fn set() {
    suite("set");
}

#[test]
fn set_if_missing() {
    suite("setIfMissing");
}

#[test]
fn unset() {
    suite("unset");
}

#[test]
fn diff_match_patch() {
    suite("diffMatchPatch");
}

#[test]
fn insert() {
    suite("insert");
}

#[test]
fn inc_dec() {
    suite("incDec");
}

#[test]
fn mixed() {
    suite("mixed");
}

#[test]
fn the_input_document_is_not_modified() {
    let original = doc(&json!({"_id": "a", "a": [1, 2, 3], "b": {"c": [4]}}));
    let patch: Patch = serde_json::from_value(json!({"id": "a", "unset": ["a[0]"]}))
        .unwrap_or_else(|e| panic!("{e}"));
    let patched = liberty_mutate::apply_patch(&original, &patch, Semantics::MutatorJs)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        json(&original),
        json!({"_id": "a", "a": [1, 2, 3], "b": {"c": [4]}})
    );
    assert_eq!(
        json(&patched),
        json!({"_id": "a", "a": [2, 3], "b": {"c": [4]}})
    );
    // The subtree the patch did not touch is shared, not copied.
    let untouched = |v: &liberty_value::Value| v.get("b").cloned().expect("the document has `b`");
    assert!(untouched(&original).ptr_eq(&untouched(&patched)));
}
