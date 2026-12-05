//! Shared test helpers for content release state machine tests.

use liberty_core::{DocumentId, ReleaseId, ReleaseState, Rev, Timestamp};
use liberty_mutate::{
    CompiledPatch, Patch, ReleaseAction, ReleaseActionKind, ReleaseIfExists, ReleasePlan,
    StoredDocument,
};
use serde_json::{Value as JsonValue, json};

use crate::fixtures;
use crate::transaction::memory::{Memory, Sequence, Settings, now, plan_with, txn};

pub(super) const ALL_ACTIONS: [ReleaseActionKind; 9] = [
    ReleaseActionKind::Create,
    ReleaseActionKind::Edit,
    ReleaseActionKind::Publish,
    ReleaseActionKind::Archive,
    ReleaseActionKind::Unarchive,
    ReleaseActionKind::Schedule,
    ReleaseActionKind::Unschedule,
    ReleaseActionKind::Delete,
    ReleaseActionKind::Import,
];

pub(super) fn rel_id(text: &str) -> ReleaseId {
    text.parse().unwrap()
}

pub(super) fn doc_id(text: &str) -> DocumentId {
    text.parse().unwrap()
}

pub(super) fn rev(text: &str) -> Rev {
    text.parse().unwrap()
}

pub(super) fn ts(text: &str) -> Timestamp {
    text.parse().unwrap()
}

pub(super) fn stored(rev_str: &str, body: &JsonValue) -> StoredDocument {
    StoredDocument {
        rev: rev(rev_str),
        updated_at: now(),
        body: fixtures::doc(body),
    }
}

pub(super) fn release_doc(id: &str, state: ReleaseState, extra: &JsonValue) -> JsonValue {
    let mut doc = json!({
        "_id": format!("_.releases.{id}"),
        "_type": "system.release",
        "name": id,
        "state": state.as_str(),
        "metadata": {"releaseType": "undecided"},
    });
    if let (Some(map), Some(extra_map)) = (doc.as_object_mut(), extra.as_object()) {
        for (k, v) in extra_map {
            map.insert(k.clone(), v.clone());
        }
    }
    doc
}

pub(super) fn compile_patch(id: &str, patch_body: &JsonValue) -> CompiledPatch {
    let mut map = patch_body.as_object().unwrap().clone();
    map.insert("id".to_owned(), JsonValue::String(id.to_owned()));
    let patch: Patch = serde_json::from_value(JsonValue::Object(map)).unwrap();
    patch.into_compiled().unwrap()
}

pub(super) fn apply_plan(memory: &mut Memory, plan: &ReleasePlan, txn_name: &str) {
    let tx = txn(txn_name);
    let mut seq = Sequence::default();
    let txn_plan = plan_with(&plan.mutations, memory, &tx, Settings::default(), &mut seq).unwrap();
    memory.commit(&txn_plan, &tx);
}

pub(super) fn build_action(
    kind: ReleaseActionKind,
    release: &ReleaseId,
    now: Timestamp,
) -> ReleaseAction {
    let release_doc_id = format!("_.releases.{release}");
    match kind {
        ReleaseActionKind::Create => ReleaseAction::Create {
            release: release.clone(),
            metadata: None,
        },
        ReleaseActionKind::Edit => ReleaseAction::Edit {
            release: release.clone(),
            patch: compile_patch(
                &release_doc_id,
                &json!({"set": {"metadata.title": "Edited"}}),
            ),
            if_revision: None,
        },
        ReleaseActionKind::Publish => ReleaseAction::Publish {
            release: release.clone(),
            if_revision: None,
        },
        ReleaseActionKind::Archive => ReleaseAction::Archive {
            release: release.clone(),
            if_revision: None,
        },
        ReleaseActionKind::Unarchive => ReleaseAction::Unarchive {
            release: release.clone(),
            if_revision: None,
        },
        ReleaseActionKind::Schedule => ReleaseAction::Schedule {
            release: release.clone(),
            publish_at: ts("2026-12-06T10:00:00Z").max(now),
        },
        ReleaseActionKind::Unschedule => ReleaseAction::Unschedule {
            release: release.clone(),
            if_revision: None,
        },
        ReleaseActionKind::Delete => ReleaseAction::Delete {
            release: release.clone(),
            if_revision: None,
        },
        ReleaseActionKind::Import => ReleaseAction::Import {
            release: release.clone(),
            document: fixtures::doc(&release_doc(
                release.as_str(),
                ReleaseState::Active,
                &json!({}),
            )),
            if_exists: ReleaseIfExists::Replace,
        },
    }
}
