//! Content release scheduling and unscheduling tests.

use liberty_core::ReleaseState;
use liberty_mutate::{ReleaseAction, ReleaseView, ScheduleChange, plan_release};
use serde_json::json;

use super::support::{apply_plan, rel_id, release_doc, rev, ts};
use crate::transaction::memory::{Memory, NOW_TEXT, now};

#[test]
fn schedule_sets_state_and_publish_at() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let mut memory = Memory::with(&[rel]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let future = ts("2026-12-10T15:30:00Z");

    let plan = plan_release(
        &ReleaseAction::Schedule {
            release: rel_id("r1"),
            publish_at: future,
        },
        ReleaseView {
            release: Some(&stored_rel),
            versions: &[],
            published: &[],
        },
        now(),
    )
    .unwrap();
    assert_eq!(plan.state, ReleaseState::Scheduled);
    assert_eq!(plan.schedule, ScheduleChange::Set(future));
    assert_eq!(plan.needs_history, Vec::new());

    apply_plan(&mut memory, &plan, "tx-sched");
    let after = &memory.json()["_.releases.r1"];
    assert_eq!(after["state"], "scheduled");
    assert_eq!(after["publishAt"], "2026-12-10T15:30:00Z");
}

#[test]
fn schedule_in_past_publishes_now() {
    let rel = release_doc("r1", ReleaseState::Active, &json!({}));
    let ver = json!({"_id": "versions.r1.a", "_type": "post", "title": "Scheduled Now"});
    let memory = Memory::with(&[rel, ver]);
    let stored_rel = memory.docs["_.releases.r1"].clone();
    let stored_versions = vec![memory.docs["versions.r1.a"].clone()];

    for publish_at in [ts("2026-12-01T00:00:00Z"), now()] {
        let mut mem = memory.clone();
        let plan = plan_release(
            &ReleaseAction::Schedule {
                release: rel_id("r1"),
                publish_at,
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
        assert_eq!(plan.schedule, ScheduleChange::Clear);

        apply_plan(&mut mem, &plan, "tx-sched-now");
        let docs = mem.json();
        assert!(!docs.contains_key("versions.r1.a"));
        assert_eq!(docs["a"]["title"], "Scheduled Now");
        assert_eq!(docs["_.releases.r1"]["state"], "published");
        assert_eq!(docs["_.releases.r1"]["publishedAt"], NOW_TEXT);
        assert_eq!(
            docs["_.releases.r1"]["finalDocumentStates"],
            json!([{"id": "versions.r1.a"}])
        );
    }
}

#[test]
fn unschedule_returns_to_active() {
    let rel = release_doc(
        "r1",
        ReleaseState::Scheduled,
        &json!({
            "publishAt": "2026-12-10T15:30:00Z",
            "error": {"message": "previous failure"}
        }),
    );
    let mut memory = Memory::with(&[rel]);
    let stored_rel = memory.docs["_.releases.r1"].clone();

    let plan = plan_release(
        &ReleaseAction::Unschedule {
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
    assert_eq!(plan.schedule, ScheduleChange::Clear);

    apply_plan(&mut memory, &plan, "tx-unsched");
    let after = &memory.json()["_.releases.r1"];
    assert_eq!(after["state"], "active");
    assert!(after.get("publishAt").is_none());
    assert!(after.get("error").is_none());
}
