//! Content release publish tests.

use liberty_core::ReleaseState;
use liberty_mutate::{ReleaseAction, ReleaseView, ScheduleChange, plan_release};
use serde_json::json;

use super::support::{apply_plan, rel_id, release_doc, rev};
use crate::transaction::memory::{Memory, NOW_TEXT, now};

#[test]
fn publish_replaces_published_with_each_version_and_deletes_versions() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let pub_a = json!({"_id": "a", "_type": "post", "title": "Old A", "_createdAt": "2024-01-01T00:00:00Z"});
    let ver_a = json!({
        "_id": "versions.r1.a",
        "_type": "post",
        "title": "New A",
        "ref": {"_ref": "other", "_weak": true, "_strengthenOnPublish": {"type": "post"}},
        "_system": {"bundleId": "r1"}
    });
    let ver_b = json!({
        "_id": "versions.r1.b",
        "_type": "post",
        "title": "Brand New B",
        "_system": {"bundleId": "r1"}
    });

    let mut memory = Memory::with(&[rel.clone(), pub_a.clone(), ver_a.clone(), ver_b.clone()]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![
        memory.docs["versions.r1.a"].clone(),
        memory.docs["versions.r1.b"].clone(),
    ];
    let stored_published = vec![memory.docs["a"].clone()];

    let plan = plan_release(
        &ReleaseAction::Publish {
            release: rel_id("r1"),
            if_revision: Some(rev("r0")),
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &stored_versions,
            published: &stored_published,
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Published);
    assert_eq!(plan.schedule, ScheduleChange::Keep);
    assert_eq!(plan.needs_history, Vec::new());

    apply_plan(&mut memory, &plan, "tx-pub");
    let docs = memory.json();
    assert!(!docs.contains_key("versions.r1.a"));
    assert!(!docs.contains_key("versions.r1.b"));
    assert_eq!(docs["a"]["_id"], "a");
    assert_eq!(docs["a"]["title"], "New A");
    assert_eq!(docs["a"]["_createdAt"], "2024-01-01T00:00:00Z");
    assert!(docs["a"].get("_system").is_none());
    // Marked reference strengthened on publish.
    assert_eq!(docs["a"]["ref"], json!({"_ref": "other"}));

    assert_eq!(docs["b"]["_id"], "b");
    assert_eq!(docs["b"]["title"], "Brand New B");
    assert!(docs["b"].get("_system").is_none());
}

#[test]
fn publish_version_with_system_delete_deletes_published() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let pub_a = json!({"_id": "a", "_type": "post", "title": "Live A"});
    let ver_a = json!({
        "_id": "versions.r1.a",
        "_type": "post",
        "title": "Live A",
        "_system": {"delete": true}
    });

    let mut memory = Memory::with(&[rel, pub_a, ver_a]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![memory.docs["versions.r1.a"].clone()];
    let stored_published = vec![memory.docs["a"].clone()];

    let plan = plan_release(
        &ReleaseAction::Publish {
            release: rel_id("r1"),
            if_revision: None,
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &stored_versions,
            published: &stored_published,
        },
        now(),
    )
    .unwrap();

    apply_plan(&mut memory, &plan, "tx-unpub");
    let docs = memory.json();
    assert!(!docs.contains_key("a"));
    assert!(!docs.contains_key("versions.r1.a"));
    assert_eq!(
        docs["_.releases.r1"]["finalDocumentStates"],
        json!([{"id": "versions.r1.a"}])
    );
}

#[test]
fn publish_version_with_system_delete_when_published_missing_succeeds() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let ver_a = json!({
        "_id": "versions.r1.a",
        "_type": "post",
        "title": "Unpublish Missing",
        "_system": {"delete": true}
    });
    let mut memory = Memory::with(&[rel, ver_a]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![memory.docs["versions.r1.a"].clone()];

    let plan = plan_release(
        &ReleaseAction::Publish {
            release: rel_id("r1"),
            if_revision: None,
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &stored_versions,
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Published);
    apply_plan(&mut memory, &plan, "tx-pub-missing");
    let docs = memory.json();
    assert!(!docs.contains_key("a"));
    assert!(!docs.contains_key("versions.r1.a"));
    assert_eq!(
        docs["_.releases.r1"]["finalDocumentStates"],
        json!([{"id": "versions.r1.a"}])
    );
}

#[test]
fn publish_sets_state_published_and_published_at() {
    let rel = release_doc(
        "r1",
        ReleaseState::Scheduled,
        &json!({"publishAt": "2026-12-05T10:00:00Z", "error": {"message": "previous attempt"}}),
    );
    let mut memory = Memory::with(&[rel]);
    let stored_rel = memory.docs["_.releases.r1"].clone();

    let plan = plan_release(
        &ReleaseAction::Publish {
            release: rel_id("r1"),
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
    assert_eq!(plan.state, ReleaseState::Published);
    assert_eq!(plan.schedule, ScheduleChange::Clear);

    apply_plan(&mut memory, &plan, "tx-pub");
    let after = &memory.json()["_.releases.r1"];
    assert_eq!(after["state"], "published");
    assert_eq!(after["publishedAt"], NOW_TEXT);
    assert!(after.get("error").is_none());
}

#[test]
fn publish_records_final_document_states() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let v1 = json!({"_id": "versions.r1.doc1", "_type": "post", "title": "One"});
    let v2 = json!({"_id": "versions.r1.doc2", "_type": "post", "title": "Two", "_system": {"delete": true}});

    let mut memory = Memory::with(&[rel, v1, v2]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![
        memory.docs["versions.r1.doc1"].clone(),
        memory.docs["versions.r1.doc2"].clone(),
    ];

    let plan = plan_release(
        &ReleaseAction::Publish {
            release: rel_id("r1"),
            if_revision: None,
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &stored_versions,
            published: &[],
        },
        now(),
    )
    .unwrap();

    apply_plan(&mut memory, &plan, "tx-pub");
    assert_eq!(
        memory.json()["_.releases.r1"]["finalDocumentStates"],
        json!([
            {"id": "versions.r1.doc1"},
            {"id": "versions.r1.doc2"}
        ])
    );
}
