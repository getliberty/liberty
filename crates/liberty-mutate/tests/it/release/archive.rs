//! Content release archive, unarchive, and finalDocumentStates validation tests.

use liberty_core::ReleaseState;
use liberty_mutate::{
    ReleaseAction, ReleaseError, ReleaseView, ScheduleChange, StoredDocument, plan_release,
};
use serde_json::json;

use super::support::{apply_plan, doc_id, rel_id, release_doc, rev, stored};
use crate::transaction::memory::{Memory, now};

#[test]
fn archive_deletes_versions_and_records_final_document_states() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let pub_a = json!({"_id": "a", "_type": "post", "title": "Published A"});
    let v1 = json!({"_id": "versions.r1.a", "_type": "post", "title": "Version A"});
    let v2 = json!({"_id": "versions.r1.b", "_type": "post", "title": "Version B"});

    let mut memory = Memory::with(&[rel, pub_a, v1, v2]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![
        memory.docs["versions.r1.a"].clone(),
        memory.docs["versions.r1.b"].clone(),
    ];

    let plan = plan_release(
        &ReleaseAction::Archive {
            release: rel_id("r1"),
            if_revision: Some(rev("r0")),
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &stored_versions,
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Archived);
    assert_eq!(plan.schedule, ScheduleChange::Keep);
    assert_eq!(plan.needs_history, Vec::new());

    apply_plan(&mut memory, &plan, "tx-arch");
    let docs = memory.json();
    assert!(!docs.contains_key("versions.r1.a"));
    assert!(!docs.contains_key("versions.r1.b"));
    // Published documents are untouched by archive.
    assert_eq!(docs["a"]["title"], "Published A");
    assert_eq!(docs["_.releases.r1"]["state"], "archived");
    assert_eq!(
        docs["_.releases.r1"]["finalDocumentStates"],
        json!([
            {"id": "versions.r1.a"},
            {"id": "versions.r1.b"}
        ])
    );
}

#[test]
fn archive_empty_release_records_empty_final_document_states() {
    let rel = release_doc("rEmpty", ReleaseState::Active, &json!({}));
    let mut memory = Memory::with(&[rel]);
    let stored_rel = memory.docs["_.releases.rEmpty"].clone();

    let plan = plan_release(
        &ReleaseAction::Archive {
            release: rel_id("rEmpty"),
            if_revision: Some(rev("r0")),
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Archived);
    assert_eq!(plan.schedule, ScheduleChange::Keep);
    assert_eq!(plan.needs_history, Vec::new());

    apply_plan(&mut memory, &plan, "tx-arch-empty");
    let after = &memory.json()["_.releases.rEmpty"];
    assert_eq!(after["state"], "archived");
    assert_eq!(after["finalDocumentStates"], json!([]));
}

#[test]
fn unarchive_requests_history_for_final_document_states() {
    let rel = release_doc(
        "r1",
        ReleaseState::Archived,
        &json!({
            "finalDocumentStates": [
                {"id": "versions.r1.a"},
                {"id": "versions.r1.b"}
            ]
        }),
    );
    let mut memory = Memory::with(&[rel]);
    let stored_rel = memory.docs["_.releases.r1"].clone();

    let plan = plan_release(
        &ReleaseAction::Unarchive {
            release: rel_id("r1"),
            if_revision: Some(rev("r0")),
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Active);
    assert_eq!(plan.schedule, ScheduleChange::Keep);
    assert_eq!(
        plan.needs_history,
        vec![doc_id("versions.r1.a"), doc_id("versions.r1.b")]
    );

    apply_plan(&mut memory, &plan, "tx-unarch");
    let after = &memory.json()["_.releases.r1"];
    assert_eq!(after["state"], "active");
    assert!(after.get("finalDocumentStates").is_none());
}

#[test]
fn unarchive_of_an_empty_release_needs_no_history() {
    for extra in [json!({"finalDocumentStates": []}), json!({})] {
        let rel = release_doc("rEmpty", ReleaseState::Archived, &extra);
        let mut memory = Memory::with(&[rel]);
        let stored_rel = memory.docs["_.releases.rEmpty"].clone();

        let plan = plan_release(
            &ReleaseAction::Unarchive {
                release: rel_id("rEmpty"),
                if_revision: None,
            },
            ReleaseView {
                release: Some(&stored_rel),
                versions: &[],
                published: &[],
            },
            now(),
        )
        .unwrap();
        assert_eq!(plan.state, ReleaseState::Active);
        assert_eq!(plan.needs_history, Vec::new());

        apply_plan(&mut memory, &plan, "tx-unarch-empty");
        assert_eq!(memory.json()["_.releases.rEmpty"]["state"], "active");
    }
}

fn assert_invalid_version_ids_rejected(active: &StoredDocument) {
    let bad_versions = [
        stored("r0", &json!({"_id": "versions.other.a", "_type": "post"})),
        stored("r0", &json!({"_id": "drafts.a", "_type": "post"})),
        stored("r0", &json!({"_type": "post"})),
    ];

    for bad in &bad_versions {
        for action in [
            ReleaseAction::Publish {
                release: rel_id("r1"),
                if_revision: None,
            },
            ReleaseAction::Archive {
                release: rel_id("r1"),
                if_revision: None,
            },
        ] {
            let err = plan_release(
                &action,
                ReleaseView {
                    release: Some(active),
                    versions: std::slice::from_ref(bad),
                    published: &[],
                },
                now(),
            )
            .unwrap_err();
            assert!(
                matches!(err, ReleaseError::InvalidData { .. }),
                "expected InvalidData, got {err:?}"
            );
        }
    }
}

fn assert_duplicate_version_ids_rejected(active: &StoredDocument) {
    let v_dup = stored("r0", &json!({"_id": "versions.r1.a", "_type": "post"}));
    let dup_slice = [v_dup.clone(), v_dup];
    for action in [
        ReleaseAction::Publish {
            release: rel_id("r1"),
            if_revision: None,
        },
        ReleaseAction::Archive {
            release: rel_id("r1"),
            if_revision: None,
        },
    ] {
        let err = plan_release(
            &action,
            ReleaseView {
                release: Some(active),
                versions: &dup_slice,
                published: &[],
            },
            now(),
        )
        .unwrap_err();
        assert!(
            matches!(err, ReleaseError::InvalidData { .. }),
            "duplicate versions must fail with InvalidData, got {err:?}"
        );
    }
}

#[test]
fn version_id_and_final_document_states_validation() {
    let active = stored("r0", &release_doc("r1", ReleaseState::Active, &json!({})));
    assert_invalid_version_ids_rejected(&active);
    assert_duplicate_version_ids_rejected(&active);

    // Malformed, wrong-release, and duplicate finalDocumentStates rejected on Unarchive.
    for bad_fds in [
        json!({"finalDocumentStates": "not-an-array"}),
        json!({"finalDocumentStates": [{}]}),
        json!({"finalDocumentStates": [{"id": "versions.other.a"}]}),
        json!({"finalDocumentStates": [{"id": "drafts.a"}]}),
        json!({"finalDocumentStates": [{"id": "versions.r1.a"}, {"id": "versions.r1.a"}]}),
    ] {
        let archived = stored("r0", &release_doc("r1", ReleaseState::Archived, &bad_fds));
        let err = plan_release(
            &ReleaseAction::Unarchive {
                release: rel_id("r1"),
                if_revision: None,
            },
            ReleaseView {
                release: Some(&archived),
                versions: &[],
                published: &[],
            },
            now(),
        )
        .unwrap_err();
        assert!(
            matches!(err, ReleaseError::InvalidData { .. }),
            "expected InvalidData for {bad_fds}, got {err:?}"
        );
    }
}
