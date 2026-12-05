//! Content release metadata edit and revision guard tests.

use liberty_core::ReleaseState;
use liberty_mutate::{
    ReleaseAction, ReleaseError, ReleaseView, RevisionMismatch, ScheduleChange, plan_release,
};
use serde_json::{Value as JsonValue, json};

use super::support::{compile_patch, rel_id, release_doc, rev, stored};
use crate::transaction::memory::{NOW_TEXT, now};

fn assert_valid_metadata_patches(view: ReleaseView<'_>) {
    for valid_patch in [
        json!({"set": {"metadata": {"title": "ok"}}}),
        json!({"set": {"metadata": {"title": "New", "releaseType": "asap"}}}),
        json!({"setIfMissing": {"metadata": {"releaseType": "undecided"}}}),
        json!({"set": {"metadata.title": "New"}}),
        json!({"setIfMissing": {"metadata.description": "Desc"}}),
        json!({"unset": ["metadata.description"]}),
        json!({"inc": {"metadata.order": 1}}),
        json!({"dec": {"metadata.order": 1}}),
        json!({"insert": {"after": "metadata.tags[-1]", "items": ["v1"]}}),
        json!({"diffMatchPatch": {"metadata.title": "@@ -1,3 +1,3 @@\n-Old\n+New\n"}}),
        json!({"set": {"['metadata'].title": "Bracketed"}}),
    ] {
        let action = ReleaseAction::Edit {
            release: rel_id("r1"),
            patch: compile_patch("_.releases.r1", &valid_patch),
            if_revision: Some(rev("r0")),
        };
        let plan = plan_release(&action, view, now()).unwrap();
        assert_eq!(plan.state, ReleaseState::Active);
        assert_eq!(plan.schedule, ScheduleChange::Keep);
    }
}

fn assert_rejected_paths(view: ReleaseView<'_>, cases: &[(JsonValue, &str)]) {
    for (bad_patch, expected_path) in cases {
        let action = ReleaseAction::Edit {
            release: rel_id("r1"),
            patch: compile_patch("_.releases.r1", bad_patch),
            if_revision: None,
        };
        let err = plan_release(&action, view, now()).unwrap_err();
        assert_eq!(
            err,
            ReleaseError::InvalidMetadataPath {
                path: (*expected_path).to_owned(),
            }
        );
    }
}

fn assert_invalid_metadata_paths(view: ReleaseView<'_>) {
    // Invalid paths across every op kind (including prefix-trick & union & recursive) fail.
    assert_rejected_paths(
        view,
        &[
            (json!({"set": {"state": "published"}}), "state"),
            (json!({"set": {"publishedAt": NOW_TEXT}}), "publishedAt"),
            (
                json!({"set": {"finalDocumentStates": []}}),
                "finalDocumentStates",
            ),
            (json!({"set": {"_id": "_.releases.other"}}), "_id"),
            (json!({"set": {"_type": "other"}}), "_type"),
            (json!({"set": {"name": "other"}}), "name"),
            (json!({"set": {"metadata2": "sneaky"}}), "metadata2"),
            (json!({"set": {"metadata_evil.x": 1}}), "metadata_evil.x"),
            (
                json!({"set": {"[metadata, state]": "x"}}),
                "[metadata, state]",
            ),
            (json!({"set": {"..metadata": "x"}}), "..metadata"),
            (json!({"set": {"[0]": {}}}), "[0]"),
            (
                json!({"set": {"[state==\"active\"]": {}}}),
                "[state==\"active\"]",
            ),
            (json!({"set": {"metadata extra": "x"}}), "metadata extra"),
            (
                json!({"setIfMissing": {"publishAt": NOW_TEXT}}),
                "publishAt",
            ),
            (json!({"unset": ["state"]}), "state"),
            (json!({"inc": {"counter": 1}}), "counter"),
            (json!({"dec": {"counter": 1}}), "counter"),
            (
                json!({"insert": {"after": "finalDocumentStates[-1]", "items": [{"id": "a"}]}}),
                "finalDocumentStates[-1]",
            ),
            (
                json!({"diffMatchPatch": {"name": "@@ -1,2 +1,2 @@\n-r1\n+r2\n"}}),
                "name",
            ),
        ],
    );
}

fn assert_invalid_metadata_root_mutations(view: ReleaseView<'_>) {
    // Operations that destroy or mutate the `metadata` root itself as non-object.
    assert_rejected_paths(
        view,
        &[
            (json!({"unset": ["metadata"]}), "metadata"),
            (json!({"unset": ["['metadata']"]}), "['metadata']"),
            (json!({"inc": {"metadata": 1}}), "metadata"),
            (json!({"dec": {"metadata": 1}}), "metadata"),
            (
                json!({"insert": {"after": "metadata", "items": ["x"]}}),
                "metadata",
            ),
            (
                json!({"diffMatchPatch": {"metadata": "@@ -1,1 +1,1 @@\n-a\n+b\n"}}),
                "metadata",
            ),
        ],
    );
}

#[test]
fn edit_patch_paths_must_start_with_metadata() {
    let existing = stored("r0", &release_doc("r1", ReleaseState::Active, &json!({})));
    let view = ReleaseView {
        release: Some(&existing),
        versions: &[],
        published: &[],
    };

    // Valid metadata patches across ops succeed.
    assert_valid_metadata_patches(view);
    assert_invalid_metadata_paths(view);
    assert_invalid_metadata_root_mutations(view);

    // Setting or setIfMissing the `metadata` root to a non-object is rejected.
    for non_obj_patch in [
        json!({"set": {"metadata": null}}),
        json!({"set": {"metadata": "str"}}),
        json!({"set": {"metadata": 42}}),
        json!({"setIfMissing": {"metadata": []}}),
    ] {
        let action = ReleaseAction::Edit {
            release: rel_id("r1"),
            patch: compile_patch("_.releases.r1", &non_obj_patch),
            if_revision: None,
        };
        let err = plan_release(&action, view, now()).unwrap_err();
        assert!(
            matches!(err, ReleaseError::InvalidData { .. }),
            "expected InvalidData for {non_obj_patch}, got {err:?}"
        );
    }
}

#[test]
fn edit_if_revision_mismatch() {
    let existing = stored(
        "rev-1",
        &release_doc("r1", ReleaseState::Active, &json!({})),
    );
    let action = ReleaseAction::Edit {
        release: rel_id("r1"),
        patch: compile_patch(
            "_.releases.r1",
            &json!({"set": {"metadata.title": "Updated"}}),
        ),
        if_revision: Some(rev("rev-stale")),
    };
    let err = plan_release(
        &action,
        ReleaseView {
            release: Some(&existing),
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        ReleaseError::RevisionMismatch {
            id: "_.releases.r1".parse().unwrap(),
            mismatch: RevisionMismatch {
                current: Some(rev("rev-1")),
                expected: rev("rev-stale"),
            },
        }
    );
}

#[test]
fn edit_patch_if_revision_mismatch_is_rejected() {
    let existing = stored(
        "rev-1",
        &release_doc("r1", ReleaseState::Active, &json!({})),
    );
    let view = ReleaseView {
        release: Some(&existing),
        versions: &[],
        published: &[],
    };
    let patch_with_stale_rev = compile_patch(
        "_.releases.r1",
        &json!({"ifRevisionID": "rev-stale", "set": {"metadata.title": "Edited"}}),
    );

    for action_rev in [None, Some(rev("rev-1"))] {
        let action = ReleaseAction::Edit {
            release: rel_id("r1"),
            patch: patch_with_stale_rev.clone(),
            if_revision: action_rev,
        };
        let err = plan_release(&action, view, now()).unwrap_err();
        assert!(
            matches!(err, ReleaseError::RevisionMismatch { .. }),
            "{err:?}"
        );
    }
}
