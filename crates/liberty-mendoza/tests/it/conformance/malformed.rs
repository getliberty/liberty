//! Malformed slice patches (wrong output or input type, ranges out of
//! bounds or inside a character) against what mendoza-js and Go do with
//! them, recorded by `tests/fixtures/crosscheck/malformed.mjs` and
//! `go/malformed_test.go` (see the crosscheck `README.md`).
//!
//! The rule for malformed slice patches: where Go
//! rejects a patch we reject it too, with a typed error, even where
//! mendoza-js clamps or coerces; where Go accepts it, we give mendoza-js's
//! result.

use liberty_mendoza::Patch;
use serde::Deserialize;
use serde_json::Value;

use crate::documents::apply;

#[derive(Deserialize)]
struct Case {
    name: String,
    left: Value,
    patch: Value,
}

/// One recorded outcome: the result, or the error message.
#[derive(Deserialize)]
struct Outcome {
    name: String,
    ok: Option<Value>,
    error: Option<String>,
}

fn lines<T: for<'de> Deserialize<'de>>(text: &str) -> Vec<T> {
    text.lines()
        .map(|line| serde_json::from_str(line).expect("fixture line parses"))
        .collect()
}

#[test]
fn malformed_slices_fail_where_go_fails_else_match_mendoza_js() {
    let cases: Vec<Case> = lines(include_str!("../../fixtures/crosscheck/malformed.jsonl"));
    let js: Vec<Outcome> = lines(include_str!("../../fixtures/crosscheck/malformed-js.jsonl"));
    let go: Vec<Outcome> = lines(include_str!("../../fixtures/crosscheck/malformed-go.jsonl"));
    assert_eq!((cases.len(), js.len(), go.len()), (18, 18, 18));
    for ((case, js), go) in cases.iter().zip(&js).zip(&go) {
        assert_eq!((&case.name, &case.name), (&js.name, &go.name));
        let patch = Patch::from_json(&case.patch).expect("decodes");
        let ours = apply(&case.left, &patch);
        match (&go.error, &js.ok) {
            (Some(_), _) => assert!(ours.is_err(), "{}: Go rejects, we gave {ours:?}", case.name),
            (None, Some(expected)) => {
                assert_eq!(ours.as_ref(), Ok(expected), "{}: as mendoza-js", case.name);
            }
            (None, None) => panic!(
                "{}: Go accepts, mendoza-js throws {:?}: no rule covers this",
                case.name, js.error
            ),
        }
    }
}
