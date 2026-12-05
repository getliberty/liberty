//! Loading fixture files and comparing against recorded results.

use liberty_mutate::ErrorClass;
use serde_json::Value;

/// A fixture document as the crate's document value. Fixtures are read
/// and written with `serde_json` (the `serde_json_convert` adapters).
pub(crate) fn doc(json: &Value) -> liberty_value::Value {
    liberty_value::Value::try_from(json).unwrap_or_else(|e| panic!("fixture {json}: {e}"))
}

/// A document value as `serde_json`, to compare with fixtures.
pub(crate) fn json(value: &liberty_value::Value) -> Value {
    Value::from(value)
}

/// The fixture `tests/fixtures/<name>`, compiled in (the crate is I/O-free,
/// its tests included).
pub(crate) fn load(name: &str) -> Value {
    let text = match name {
        "differential.json" => include_str!("../fixtures/differential.json"),
        "differential_random.json" => include_str!("../fixtures/differential_random.json"),
        "matcher_cases.json" => include_str!("../fixtures/matcher_cases.json"),
        "patch_examples.json" => include_str!("../fixtures/patch_examples.json"),
        "path_cases.json" => include_str!("../fixtures/path_cases.json"),
        other => panic!("no fixture {other} in tests/fixtures"),
    };
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Fails with every mismatch listed, so one run shows all failing cases.
pub(crate) fn assert_all_pass(suite: &str, total: usize, failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{suite}: {} of {total} cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Compares an outcome with a recorded `{ok}` or `{error, class}`. Documents
/// are compared serialized, so key order counts as it does in JSON.
pub(crate) fn check_outcome(
    outcome: Result<Value, (ErrorClass, String)>,
    expected: &Value,
) -> Result<(), String> {
    match (outcome, expected.get("ok")) {
        (Ok(got), Some(want)) => {
            let (got, want) = (got.to_string(), want.to_string());
            if got == want {
                Ok(())
            } else {
                Err(format!("got {got}, expected {want}"))
            }
        }
        (Ok(got), None) => Err(format!("got {got}, expected error {}", expected["error"])),
        (Err((class, e)), None) => {
            let want = match expected["class"].as_str() {
                Some("parse") => ErrorClass::Parse,
                Some("apply") => ErrorClass::Apply,
                other => return Err(format!("fixture has no error class: {other:?}")),
            };
            if class == want {
                Ok(())
            } else {
                Err(format!("{class:?} error {e}, expected a {want:?} error"))
            }
        }
        (Err((_, e)), Some(want)) => Err(format!("error {e}, expected {want}")),
    }
}
