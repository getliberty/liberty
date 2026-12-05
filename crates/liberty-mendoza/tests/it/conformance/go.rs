//! Conformance with the Go reference: its patches apply correctly here, its
//! test documents round-trip through our encoder, and its wire form survives
//! a decode/encode cycle unchanged.

use liberty_mendoza::Patch;

use super::fixtures::go_cases;
use crate::documents::{apply, diff, double_diff};

#[test]
fn fixture_set_is_complete() {
    let cases = go_cases();
    let upstream = cases
        .iter()
        .filter(|case| case.origin.contains("roundtrip_test.go"))
        .count();
    assert_eq!(upstream, 22);
    assert_eq!(cases.len(), 64);
}

/// Go patches that index keys in UTF-8 byte order where mendoza-js (and this
/// crate) use UTF-16 order, so they do not reproduce the right document under
/// mendoza-js semantics. Our own patches for these pairs do round-trip
/// (`our_patches_round_trip_the_go_documents`). Only the forward patch of
/// the last key-deletion example is affected: it deletes field 1 of
/// `{"a", "\u{FFFF}", "\u{1F600}"}`, which is U+FFFF in byte order but the
/// emoji in UTF-16 order. (The preceding example mixes the same keys, but its
/// Go patches only address field 0, `"a"`, which both orders agree on.)
const GO_FORWARD_NOT_MENDOZA_JS_COMPATIBLE: &[&str] = &["openlake extra 12"];

#[test]
fn go_patches_apply_to_the_expected_documents() {
    for case in go_cases() {
        let forward = Patch::from_json(&case.patch).expect("Go patch decodes");
        let backward = Patch::from_json(&case.reverse).expect("Go patch decodes");
        if GO_FORWARD_NOT_MENDOZA_JS_COMPATIBLE.contains(&case.origin.as_str()) {
            assert_ne!(
                apply(&case.left, &forward).as_ref(),
                Ok(&case.right),
                "{}: expected the Go byte-order patch to diverge",
                case.origin
            );
            let ours = diff(&case.left, &case.right).expect("shallow documents diff");
            assert_eq!(apply(&case.left, &ours).as_ref(), Ok(&case.right));
        } else {
            assert_eq!(
                apply(&case.left, &forward).as_ref(),
                Ok(&case.right),
                "{}: forward",
                case.origin
            );
        }
        assert_eq!(
            apply(&case.right, &backward).as_ref(),
            Ok(&case.left),
            "{}: reverse",
            case.origin
        );
    }
}

#[test]
fn go_patches_reencode_to_the_same_wire_array() {
    for case in go_cases() {
        for wire in [&case.patch, &case.reverse] {
            let patch = Patch::from_json(wire).expect("Go patch decodes");
            assert_eq!(&patch.to_json(), wire, "{}", case.origin);
            assert_eq!(&serde_json::to_value(&patch).expect("serializes"), wire);
        }
    }
}

#[test]
fn our_patches_round_trip_the_go_documents() {
    for case in go_cases() {
        let forward = diff(&case.left, &case.right).expect("shallow documents diff");
        assert_eq!(
            apply(&case.left, &forward).as_ref(),
            Ok(&case.right),
            "{}: {}",
            case.origin,
            forward.to_json()
        );

        let (there, back) = double_diff(&case.left, &case.right).expect("shallow documents diff");
        assert_eq!(there, forward, "{}", case.origin);
        assert_eq!(
            apply(&case.right, &back).as_ref(),
            Ok(&case.left),
            "{}: reverse",
            case.origin
        );

        let decoded = Patch::from_json(&forward.to_json()).expect("our patch decodes");
        assert_eq!(decoded, forward);
    }
}

#[test]
fn our_patches_are_never_larger_than_go_patches() {
    for case in go_cases() {
        let ours = diff(&case.left, &case.right)
            .expect("shallow documents diff")
            .to_json()
            .to_string();
        let theirs = case.patch.to_string();
        assert!(
            ours.len() <= theirs.len(),
            "{}: ours {ours} vs Go {theirs}",
            case.origin
        );
    }
}

#[test]
fn identical_documents_give_an_empty_patch() {
    for case in go_cases() {
        assert!(
            diff(&case.left, &case.left)
                .expect("shallow documents diff")
                .is_empty()
        );
    }
}
