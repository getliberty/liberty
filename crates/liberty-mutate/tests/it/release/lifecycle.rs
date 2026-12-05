//! Content release creation, deletion, and state transition matrix tests.

use liberty_core::{ReleaseId, ReleaseIdError, ReleaseState};
use liberty_mutate::{
    ReleaseAction, ReleaseActionKind, ReleaseError, ReleaseView, ScheduleChange, plan_release,
};
use serde_json::json;

use super::support::{ALL_ACTIONS, apply_plan, build_action, rel_id, release_doc, rev, stored};
use crate::fixtures;
use crate::transaction::memory::{Memory, now};

#[test]
fn create_writes_release_document_with_default_metadata() {
    let action = ReleaseAction::Create {
        release: rel_id("rSpring"),
        metadata: None,
    };
    let view = ReleaseView {
        release: None,
        versions: &[],
        published: &[],
    };
    let plan = plan_release(&action, view, now()).unwrap();
    assert_eq!(plan.state, ReleaseState::Active);
    assert_eq!(plan.schedule, ScheduleChange::Keep);
    assert_eq!(plan.needs_history, Vec::new());

    let mut memory = Memory::default();
    apply_plan(&mut memory, &plan, "tx-create");
    let created = memory.json().remove("_.releases.rSpring").unwrap();
    assert_eq!(created["_id"], "_.releases.rSpring");
    assert_eq!(created["_type"], "system.release");
    assert_eq!(created["name"], "rSpring");
    assert_eq!(created["state"], "active");
    assert_eq!(created["metadata"], json!({"releaseType": "undecided"}));
}

#[test]
fn create_with_custom_metadata_preserves_metadata() {
    let custom = json!({
        "_type": "sanity.releaseMetadata",
        "title": "Spring Launch",
        "releaseType": "asap",
        "cardinality": "many"
    });
    let action = ReleaseAction::Create {
        release: rel_id("rSpring"),
        metadata: Some(fixtures::doc(&custom)),
    };
    let plan = plan_release(
        &action,
        ReleaseView {
            release: None,
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    let mut memory = Memory::default();
    apply_plan(&mut memory, &plan, "tx-create");
    let created = memory.json().remove("_.releases.rSpring").unwrap();
    assert_eq!(created["metadata"], custom);
}

#[test]
fn create_existing_is_already_exists() {
    let existing = stored(
        "r0",
        &release_doc("rSpring", ReleaseState::Active, &json!({})),
    );
    let action = ReleaseAction::Create {
        release: rel_id("rSpring"),
        metadata: None,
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
    assert!(matches!(err, ReleaseError::AlreadyExists { .. }), "{err:?}");
}

#[test]
fn create_reserved_names_drafts_published_rejected() {
    assert_eq!(
        "drafts".parse::<ReleaseId>(),
        Err(ReleaseIdError::Reserved("drafts".to_owned()))
    );
    assert_eq!(
        "published".parse::<ReleaseId>(),
        Err(ReleaseIdError::Reserved("published".to_owned()))
    );
}

#[test]
fn delete_from_other_states_is_not_permitted_to_transition() {
    // Allowed only from Archived and Published.
    for state in [ReleaseState::Archived, ReleaseState::Published] {
        let rel = release_doc("r1", state, &json!({}));
        let mut memory = Memory::with(&[rel]);
        let stored_rel = memory.docs["_.releases.r1"].clone();

        let plan = plan_release(
            &ReleaseAction::Delete {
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
        assert_eq!(plan.state, state);
        apply_plan(&mut memory, &plan, "tx-del");
        assert!(!memory.json().contains_key("_.releases.r1"));
    }

    // Rejected from every other state.
    for state in ReleaseState::ALL
        .into_iter()
        .filter(|s| !matches!(s, ReleaseState::Archived | ReleaseState::Published))
    {
        let existing = stored("r0", &release_doc("r1", state, &json!({})));
        let err = plan_release(
            &ReleaseAction::Delete {
                release: rel_id("r1"),
                if_revision: None,
            },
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
            ReleaseError::InvalidTransition {
                release: rel_id("r1"),
                from: state,
                action: ReleaseActionKind::Delete,
            },
            "state {state}"
        );
    }
}

#[test]
fn no_action_accepted_in_a_transient_state() {
    let release = rel_id("r1");
    for state in ReleaseState::ALL.into_iter().filter(|s| s.is_transient()) {
        let existing = stored("r0", &release_doc("r1", state, &json!({})));
        let view = ReleaseView {
            release: Some(&existing),
            versions: &[],
            published: &[],
        };
        for kind in ALL_ACTIONS {
            let action = build_action(kind, &release, now());
            let err = plan_release(&action, view, now()).unwrap_err();
            assert_eq!(
                err,
                ReleaseError::InvalidTransition {
                    release: release.clone(),
                    from: state,
                    action: kind,
                },
                "transient state {state} must reject {kind:?}"
            );
        }
    }
}

/// OQ-27 (oracle `release-lifecycle`): edit is allowed while active,
/// scheduled and archived.
fn is_allowed_transition(from: ReleaseState, kind: ReleaseActionKind) -> bool {
    matches!(
        (from, kind),
        (
            ReleaseState::Active,
            ReleaseActionKind::Edit
                | ReleaseActionKind::Schedule
                | ReleaseActionKind::Publish
                | ReleaseActionKind::Archive
        ) | (
            ReleaseState::Scheduled,
            ReleaseActionKind::Edit | ReleaseActionKind::Unschedule | ReleaseActionKind::Publish
        ) | (
            ReleaseState::Archived,
            ReleaseActionKind::Edit | ReleaseActionKind::Unarchive | ReleaseActionKind::Delete
        ) | (ReleaseState::Published, ReleaseActionKind::Delete)
    )
}

fn assert_existing_state_transitions(release: &ReleaseId) {
    for state in ReleaseState::ALL {
        let existing = stored("r0", &release_doc("rMatrix", state, &json!({})));
        let view = ReleaseView {
            release: Some(&existing),
            versions: &[],
            published: &[],
        };
        for kind in ALL_ACTIONS {
            let action = build_action(kind, release, now());
            let result = plan_release(&action, view, now());
            if state.is_transient() {
                assert_eq!(
                    result.unwrap_err(),
                    ReleaseError::InvalidTransition {
                        release: release.clone(),
                        from: state,
                        action: kind,
                    },
                    "({state}, {kind:?})"
                );
            } else if kind == ReleaseActionKind::Create {
                assert!(
                    matches!(result, Err(ReleaseError::AlreadyExists { .. })),
                    "({state}, Create)"
                );
            } else if kind == ReleaseActionKind::Import || is_allowed_transition(state, kind) {
                assert!(
                    result.is_ok(),
                    "({state}, {kind:?}) should succeed: {result:?}"
                );
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    ReleaseError::InvalidTransition {
                        release: release.clone(),
                        from: state,
                        action: kind,
                    },
                    "({state}, {kind:?})"
                );
            }
        }
    }
}

#[test]
fn every_invalid_transition_is_typed() {
    let release = rel_id("rMatrix");
    assert_existing_state_transitions(&release);

    // Absent release rejects every action except Create and Import with NotFound.
    let empty_view = ReleaseView {
        release: None,
        versions: &[],
        published: &[],
    };
    for kind in ALL_ACTIONS {
        let action = build_action(kind, &release, now());
        let result = plan_release(&action, empty_view, now());
        if matches!(kind, ReleaseActionKind::Create | ReleaseActionKind::Import) {
            assert!(result.is_ok(), "(None, {kind:?}) should succeed");
        } else {
            assert!(
                matches!(result, Err(ReleaseError::NotFound { .. })),
                "(None, {kind:?})"
            );
        }
    }
}
