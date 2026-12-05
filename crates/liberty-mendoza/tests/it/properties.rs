//! Property tests: patches round-trip arbitrary and Sanity-like document
//! pairs, survive the wire format, and decoding or applying arbitrary input
//! never panics.

use liberty_mendoza::{DiffOptions, Patch};
use proptest::prelude::*;

use crate::documents::{apply, diff, diff_with_stats, double_diff};
use crate::strategies::{Edited, json, pair, reference_list_pair, sanity_edits, wire_patch};

/// Only a panic fails the `never_panics` properties: either outcome is fine,
/// but an error must still say what went wrong.
fn settled<T, E: std::fmt::Display>(outcome: Result<T, E>) {
    if let Err(error) = outcome {
        assert!(!error.to_string().is_empty(), "an error without a message");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn patch_reconstructs_right((left, right) in pair()) {
        let patch = diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(apply(&left, &patch), Ok(right.clone()));
        if left == right {
            prop_assert!(patch.is_empty());
        }
    }

    #[test]
    fn double_patch_reconstructs_both_sides((left, right) in pair()) {
        let (forward, backward) = double_diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(apply(&left, &forward), Ok(right.clone()));
        prop_assert_eq!(apply(&right, &backward), Ok(left));
    }

    #[test]
    fn created_patches_survive_the_wire((left, right) in pair()) {
        let patch = diff(&left, &right).expect("shallow documents diff");
        let text = serde_json::to_string(&patch).expect("serializes");
        let parsed: Patch = serde_json::from_str(&text).expect("deserializes");
        prop_assert_eq!(&parsed, &patch);
        prop_assert_eq!(Patch::from_json(&patch.to_json()), Ok(patch.clone()));
        prop_assert_eq!(Patch::try_from(patch.to_json()), Ok(patch));
    }

    #[test]
    fn decoding_and_applying_never_panics(left in json(), wire in wire_patch()) {
        if let Ok(patch) = Patch::from_json(&wire) {
            settled(apply(&left, &patch));
            prop_assert_eq!(patch.to_json().as_array().map(Vec::len), wire.as_array().map(Vec::len));
        }
    }

    #[test]
    fn deserializing_arbitrary_json_never_panics(value in json()) {
        settled(serde_json::from_value::<Patch>(value));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn sanity_edits_round_trip_with_small_patches(edited in sanity_edits()) {
        let Edited { left, right, edits, written } = edited;
        let (forward, backward) = double_diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(apply(&left, &forward), Ok(right.clone()));
        prop_assert_eq!(apply(&right, &backward), Ok(left));
        // The patch costs what the edits wrote plus a little per edit, not
        // a share of the document.
        let patch_len = forward.to_json().to_string().len();
        let budget = written + 80 * edits + 80;
        prop_assert!(patch_len <= budget, "patch {} bytes, budget {}: {}", patch_len, budget, forward.to_json());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Long lists where the candidate search is capped still round-trip,
    /// and cost no more than writing the list out.
    #[test]
    fn capped_candidate_search_round_trips((left, right) in reference_list_pair()) {
        let (forward, backward) = double_diff(&left, &right).expect("shallow documents diff");
        prop_assert_eq!(apply(&left, &forward), Ok(right.clone()));
        prop_assert_eq!(apply(&right, &backward), Ok(left));
        let patch_len = forward.to_json().to_string().len();
        prop_assert!(patch_len <= right.to_string().len(), "patch {} bytes", patch_len);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// The candidate cap and the work budget cost little: on inputs small
    /// enough to search fully, the patch is at most twice the size of the
    /// one found without the budget.
    #[test]
    fn bounded_patches_are_close_to_unbounded((left, right) in pair()) {
        let (bounded, _) = diff_with_stats(&left, &right, DiffOptions::default()).expect("shallow documents diff");
        let unbounded_options = DiffOptions { unbounded: true, ..DiffOptions::default() };
        let (unbounded, _) = diff_with_stats(&left, &right, unbounded_options).expect("shallow documents diff");
        let bounded_len = bounded.to_json().to_string().len();
        let unbounded_len = unbounded.to_json().to_string().len();
        prop_assert!(
            bounded_len <= 2 * unbounded_len.max(1),
            "bounded {} vs unbounded {} bytes", bounded_len, unbounded_len
        );
    }

    #[test]
    fn bounded_reference_lists_are_close_to_unbounded((left, right) in reference_list_pair()) {
        let (bounded, _) = diff_with_stats(&left, &right, DiffOptions::default()).expect("shallow documents diff");
        let unbounded_options = DiffOptions { unbounded: true, ..DiffOptions::default() };
        let (unbounded, _) = diff_with_stats(&left, &right, unbounded_options).expect("shallow documents diff");
        let bounded_len = bounded.to_json().to_string().len();
        let unbounded_len = unbounded.to_json().to_string().len();
        prop_assert!(
            bounded_len <= 2 * unbounded_len.max(1),
            "bounded {} vs unbounded {} bytes", bounded_len, unbounded_len
        );
    }
}
