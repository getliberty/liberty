//! Conformance with mendoza-js, the decoder Studio runs: every patch its test
//! suite applies gives the same document here, and every patch it rejects is
//! rejected here too.

use liberty_mendoza::Patch;

use super::fixtures::js_cases;
use crate::documents::apply;

/// Patches mendoza-js accepts by accident and this port rejects: its "does
/// not mutate the input" test runs `ArrayAppendSlice` on a *string* input,
/// which JS slices into an array of characters.
const DELIBERATELY_REJECTED: &[&str] = &[r#"[19,0,17,1,"x",11,0,21,0,1,20,"new",15]"#];

#[test]
fn fixture_set_is_complete() {
    let cases = js_cases();
    assert_eq!(cases.len(), 3059);
    assert!(cases.iter().any(|c| c.source.contains("simple-patcher")));
    assert!(
        cases
            .iter()
            .any(|c| c.source.contains("incremental-patcher"))
    );
}

#[test]
fn accepted_patches_produce_the_same_document() {
    let mut checked = 0;
    let mut mismatches = 0;
    for case in js_cases() {
        let Some(expected) = &case.right else {
            continue;
        };
        let patch = Patch::from_json(&case.patch)
            .unwrap_or_else(|err| panic!("{} decodes {}: {err}", case.source, case.patch));
        let result = apply(&case.left, &patch);
        if DELIBERATELY_REJECTED.contains(&case.patch.to_string().as_str()) {
            assert!(result.is_err(), "{}", case.patch);
            continue;
        }
        if result.as_ref() != Ok(expected) {
            eprintln!(
                "{}: left {} patch {} -> {result:?}",
                case.source, case.left, case.patch
            );
            mismatches += 1;
        }
        checked += 1;
    }
    assert_eq!(mismatches, 0);
    assert!(checked > 3000);
}

#[test]
fn rejected_patches_are_rejected() {
    let mut checked = 0;
    for case in js_cases() {
        let Some(message) = &case.error else { continue };
        let result = Patch::from_json(&case.patch).and_then(|p| apply(&case.left, &p));
        assert!(
            result.is_err(),
            "{}: mendoza-js threw {message:?} on {}",
            case.source,
            case.patch
        );
        checked += 1;
    }
    assert_eq!(checked, 4);
}
