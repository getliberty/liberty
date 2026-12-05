//! Cases written for Liberty whose expected results were recorded by
//! running `@sanity/mutator` itself (`tests/fixtures/oracle/gen.mjs`):
//! quirks, edge cases, Unicode `diffMatchPatch` and a seeded random corpus.
//! All run under [`Semantics::MutatorJs`].

use liberty_mutate::{ErrorClass, Patch, Semantics, apply_patch};
use serde_json::Value;

use crate::fixtures::{assert_all_pass, check_outcome, doc, json, load};

/// `Err` describes a divergence from the recorded result, or an original
/// document the apply changed (it must only ever change its own copy).
fn run(case: &Value) -> Result<(), String> {
    let original = doc(&case["doc"]);
    let before = original.to_json_string();
    let outcome = serde_json::from_value::<Patch>(case["patch"].clone())
        .map_err(|e| (ErrorClass::Parse, e.to_string()))
        .and_then(|patch| {
            apply_patch(&original, &patch, Semantics::MutatorJs)
                .map(|patched| json(&patched))
                .map_err(|e| (e.class(), e.to_string()))
        });
    if original.to_json_string() != before {
        return Err(format!(
            "the original changed to {}",
            original.to_json_string()
        ));
    }
    check_outcome(outcome, &case["expected"])
}

fn suite(file: &str) {
    let cases = load(file)["cases"]
        .as_array()
        .cloned()
        .expect("the fixture holds an array");
    assert!(!cases.is_empty(), "no cases in {file}");
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            run(case)
                .err()
                .map(|e| format!("{} {}: {e}", case["name"], case["patch"]))
        })
        .collect();
    assert_all_pass(file, cases.len(), &failures);
}

#[test]
fn handwritten_cases() {
    suite("differential.json");
}

#[test]
fn random_corpus() {
    suite("differential_random.json");
}
