//! Content release import tests.

use liberty_core::{ReleaseId, ReleaseState};
use liberty_mutate::{
    ReleaseAction, ReleaseError, ReleaseIfExists, ReleaseView, ScheduleChange, plan_release,
};
use serde_json::{Value as JsonValue, json};

use super::support::{apply_plan, rel_id, release_doc, stored, ts};
use crate::fixtures;
use crate::transaction::memory::{Memory, now};

fn assert_import_when_absent(release: &ReleaseId, imported: &JsonValue) {
    for if_exists in [
        ReleaseIfExists::Fail,
        ReleaseIfExists::Ignore,
        ReleaseIfExists::Replace,
    ] {
        let plan = plan_release(
            &ReleaseAction::Import {
                release: release.clone(),
                document: fixtures::doc(imported),
                if_exists,
            },
            ReleaseView {
                release: None,
                versions: &[],
                published: &[],
            },
            now(),
        )
        .unwrap();
        assert_eq!(plan.state, ReleaseState::Archived);
        let mut memory = Memory::default();
        apply_plan(&mut memory, &plan, "tx-imp-new");
        let created = &memory.json()["_.releases.rImp"];
        assert_eq!(created["state"], "archived");
        assert_eq!(created["metadata"]["title"], "Imported");
    }
}

fn assert_import_when_existing(release: &ReleaseId, imported: &JsonValue) {
    let existing = release_doc(
        "rImp",
        ReleaseState::Scheduled,
        &json!({
            "metadata": {"title": "Existing", "releaseType": "scheduled"},
            "publishAt": "2026-12-20T00:00:00Z"
        }),
    );
    let stored_existing = stored("r0", &existing);
    let view = ReleaseView {
        release: Some(&stored_existing),
        versions: &[],
        published: &[],
    };

    let err = plan_release(
        &ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(imported),
            if_exists: ReleaseIfExists::Fail,
        },
        view,
        now(),
    )
    .unwrap_err();
    assert!(matches!(err, ReleaseError::AlreadyExists { .. }), "{err:?}");

    let ignored = plan_release(
        &ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(imported),
            if_exists: ReleaseIfExists::Ignore,
        },
        view,
        now(),
    )
    .unwrap();
    assert_eq!(ignored.mutations.len(), 0);
    assert_eq!(ignored.state, ReleaseState::Scheduled);
    assert_eq!(ignored.schedule, ScheduleChange::Keep);

    let replaced = plan_release(
        &ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(imported),
            if_exists: ReleaseIfExists::Replace,
        },
        view,
        now(),
    )
    .unwrap();
    assert_eq!(replaced.state, ReleaseState::Archived);
    assert_eq!(replaced.schedule, ScheduleChange::Clear);
    let mut memory = Memory::with(&[existing]);
    apply_plan(&mut memory, &replaced, "tx-imp-replace");
    let after = &memory.json()["_.releases.rImp"];
    assert_eq!(after["state"], "archived");
    assert_eq!(after["metadata"]["title"], "Imported");
}

#[test]
fn import_if_exists_fail_ignore_replace() {
    let release = rel_id("rImp");
    let imported = release_doc(
        "rImp",
        ReleaseState::Archived,
        &json!({
            "metadata": {"title": "Imported", "releaseType": "asap"},
            "finalDocumentStates": [{"id": "versions.rImp.a"}]
        }),
    );

    // When absent, all three policies create the release document.
    assert_import_when_absent(&release, &imported);

    // When existing: Fail -> AlreadyExists, Ignore -> no mutations, Replace -> replaces doc.
    assert_import_when_existing(&release, &imported);
}

fn assert_scheduled_import_sets_schedule(release: &ReleaseId) {
    let target_ts = ts("2026-12-20T00:00:00Z");
    let scheduled_doc = release_doc(
        "rSched",
        ReleaseState::Scheduled,
        &json!({"publishAt": "2026-12-20T00:00:00Z"}),
    );

    // Scheduled import when absent sets schedule.
    let plan = plan_release(
        &ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(&scheduled_doc),
            if_exists: ReleaseIfExists::Fail,
        },
        ReleaseView {
            release: None,
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Scheduled);
    assert_eq!(plan.schedule, ScheduleChange::Set(target_ts));

    // Scheduled import with Replace over existing Active sets schedule.
    let active_existing = stored(
        "r0",
        &release_doc("rSched", ReleaseState::Active, &json!({})),
    );
    let replaced = plan_release(
        &ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(&scheduled_doc),
            if_exists: ReleaseIfExists::Replace,
        },
        ReleaseView {
            release: Some(&active_existing),
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(replaced.state, ReleaseState::Scheduled);
    assert_eq!(replaced.schedule, ScheduleChange::Set(target_ts));
}

#[test]
fn import_scheduled_and_invalid_documents() {
    let release = rel_id("rSched");
    assert_scheduled_import_sets_schedule(&release);

    // Scheduled missing or invalid publishAt, transient state, and mismatched _id/_type/name fail.
    for bad_doc in [
        release_doc("rSched", ReleaseState::Scheduled, &json!({})),
        release_doc(
            "rSched",
            ReleaseState::Scheduled,
            &json!({"publishAt": "not-a-timestamp"}),
        ),
        release_doc("rSched", ReleaseState::Publishing, &json!({})),
        json!({"_id": "_.releases.other", "_type": "system.release", "name": "rSched", "state": "active"}),
        json!({"_id": "_.releases.rSched", "_type": "wrong.type", "name": "rSched", "state": "active"}),
        json!({"_id": "_.releases.rSched", "_type": "system.release", "name": "other", "state": "active"}),
    ] {
        let err = plan_release(
            &ReleaseAction::Import {
                release: release.clone(),
                document: fixtures::doc(&bad_doc),
                if_exists: ReleaseIfExists::Replace,
            },
            ReleaseView {
                release: None,
                versions: &[],
                published: &[],
            },
            now(),
        )
        .unwrap_err();
        assert!(
            matches!(err, ReleaseError::InvalidData { .. }),
            "expected InvalidData for {bad_doc}, got {err:?}"
        );
    }
}
