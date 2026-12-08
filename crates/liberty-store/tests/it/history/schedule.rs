//! Schedule, unschedule, and scheduled-publish document events (WP §7.5, M5-H1).

use std::num::NonZeroUsize;

use liberty_core::{DocumentId, ReleaseId, Rev, Timestamp};
use liberty_store::{
    DocumentEvent, DocumentEventKind as K, EventsRequest, PublishCause, ReadAccess, ScheduleState,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{ids, lake};
use crate::commit::fixture::Lake;

async fn events(lake: &Lake, id: &str) -> Vec<(String, K)> {
    page_all(lake, &ids(&[id]).remove(0), 100)
        .await
        .into_iter()
        .map(|e| (e.txn.to_string(), e.kind))
        .collect()
}

async fn page_all(lake: &Lake, id: &DocumentId, limit: usize) -> Vec<DocumentEvent> {
    let (mut out, mut before) = (Vec::new(), None);
    loop {
        let req = EventsRequest {
            id: id.clone(),
            limit: NonZeroUsize::new(limit).unwrap(),
            before,
        };
        let page = lake
            .store
            .document_events(&lake.ds, ReadAccess::All, &req)
            .await
            .unwrap();
        assert!(page.events.len() <= limit);
        out.extend(page.events);
        match page.next {
            Some(next) => before = Some(next),
            None => return out,
        }
    }
}

fn rev(txn: &str) -> Rev {
    txn.parse().unwrap()
}

fn sched(rel: &ReleaseId, ver: &DocumentId, vrev: &str, state: ScheduleState, at: &str) -> K {
    K::ScheduleVersion {
        release: rel.clone(),
        version: ver.clone(),
        version_revision: rev(vrev),
        state,
        publish_at: at.parse::<Timestamp>().unwrap(),
    }
}

fn unsched(rel: &ReleaseId, ver: &DocumentId, vrev: &str) -> K {
    K::UnscheduleVersion {
        release: rel.clone(),
        version: ver.clone(),
        version_revision: rev(vrev),
    }
}

fn published(ver: &DocumentId, vrev: &str, cause: PublishCause) -> K {
    K::Publish {
        version: ver.clone(),
        version_revision: rev(vrev),
        cause,
    }
}

const CREATE_R1: &str =
    r#"[{"create":{"_id":"_.releases.r1","_type":"system.release","name":"r1","state":"active"}}]"#;
const CREATE_V1: &str = r#"[{"create":{"_id":"versions.r1.a","_type":"post","title":"v1"}}]"#;
const SCHED_1: &str = r#"[{"patch":{"id":"_.releases.r1","set":{"state":"scheduled","publishAt":"2026-12-20T10:00:00Z"}}}]"#;
const SCHED_2: &str = r#"[{"patch":{"id":"_.releases.r1","set":{"state":"scheduled","publishAt":"2026-12-21T10:00:00Z"}}}]"#;
const UNSCHED_R1: &str =
    r#"[{"patch":{"id":"_.releases.r1","set":{"state":"active"},"unset":["publishAt"]}}]"#;
const UNSCHEDULING_R1: &str =
    r#"[{"patch":{"id":"_.releases.r1","set":{"state":"unscheduling"}}}]"#;
const PUB_R1: &str = r#"[{"patch":{"id":"_.releases.r1","set":{"state":"published"}}},{"createOrReplace":{"_id":"a","_type":"post","title":"v1"}},{"delete":{"id":"versions.r1.a"}}]"#;

/// Scheduling and unscheduling `_.releases.<r>` emits `ScheduleVersion` and
/// `UnscheduleVersion` on `versions.<r>.<id>` (never on `<id>`), with `state`
/// reflecting whether that schedule is pending, unscheduled, or published.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_schedule_and_unschedule_document_version(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (at1, at2) = ("2026-12-20T10:00:00Z", "2026-12-21T10:00:00Z");
    let log = [
        ("t1", "u1", CREATE_R1),
        ("t2", "u1", CREATE_V1),
        ("t3", "u1", SCHED_1),
        ("t4", "u2", UNSCHED_R1),
        ("t5", "u2", SCHED_2),
    ];
    let lake = lake(pool, &connect, &log).await;
    let ver = ids(&["versions.r1.a"]).remove(0);
    let rel: ReleaseId = "r1".parse().unwrap();
    assert_eq!(
        events(&lake, "versions.r1.a").await,
        [
            (
                "t5".to_owned(),
                sched(&rel, &ver, "t2", ScheduleState::Pending, at2)
            ),
            ("t4".to_owned(), unsched(&rel, &ver, "t2")),
            (
                "t3".to_owned(),
                sched(&rel, &ver, "t2", ScheduleState::Unscheduled, at1)
            ),
            ("t2".to_owned(), K::CreateVersion { version: ver }),
        ]
    );
    assert_eq!(events(&lake, "a").await, Vec::new());
}

/// Publishing a scheduled release in one transaction sets `publishCause: release.schedule`
/// (derived from the release document's `scheduled -> published` write in the same txn)
/// and marks the prior schedule event `ScheduleState::Published`.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_release_schedule_publish_cause(pool: PgPoolOptions, connect: PgConnectOptions) {
    let at = "2026-12-20T10:00:00Z";
    let log = [
        ("t1", "u1", CREATE_R1),
        ("t2", "u1", CREATE_V1),
        ("t3", "u1", SCHED_1),
        ("t4", "u1", PUB_R1),
    ];
    let lake = lake(pool, &connect, &log).await;
    let ver = ids(&["versions.r1.a"]).remove(0);
    let rel: ReleaseId = "r1".parse().unwrap();
    let pub_ev = published(&ver, "t2", PublishCause::ReleaseSchedule);
    assert_eq!(
        events(&lake, "a").await,
        [("t4".to_owned(), pub_ev.clone())]
    );
    assert_eq!(
        events(&lake, "versions.r1.a").await,
        [
            ("t4".to_owned(), pub_ev),
            (
                "t3".to_owned(),
                sched(&rel, &ver, "t2", ScheduleState::Published, at)
            ),
            ("t2".to_owned(), K::CreateVersion { version: ver }),
        ]
    );
}

/// One release publish transaction touching many families names the release on every family.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_release_publish_of_many_families_names_the_release(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let log = [
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"_.releases.r2","_type":"system.release","name":"r2","state":"active"}}]"#,
        ),
        (
            "t2",
            "u1",
            r#"[{"create":{"_id":"versions.r2.alpha","_type":"post","n":1}},{"create":{"_id":"versions.r2.beta","_type":"post","n":2}}]"#,
        ),
        (
            "t3",
            "u1",
            r#"[{"patch":{"id":"_.releases.r2","set":{"state":"published"}}},{"createOrReplace":{"_id":"alpha","_type":"post","n":1}},{"delete":{"id":"versions.r2.alpha"}},{"createOrReplace":{"_id":"beta","_type":"post","n":2}},{"delete":{"id":"versions.r2.beta"}}]"#,
        ),
    ];
    let lake = lake(pool, &connect, &log).await;
    for name in ["alpha", "beta"] {
        let ver = ids(&[&format!("versions.r2.{name}")]).remove(0);
        assert_eq!(
            events(&lake, name).await,
            [(
                "t3".to_owned(),
                published(&ver, "t2", PublishCause::Release)
            )]
        );
    }
}

/// Multi-step `scheduled -> unscheduling -> active` emits `UnscheduleVersion`
/// and marks the prior schedule `Unscheduled`, and `limit = 1` pagination
/// across `Publish(ReleaseSchedule) -> Schedule(Published) -> Unschedule ->
/// Schedule(Unscheduled) -> CreateVersion` matches the unpaged derivation.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_unscheduling_transient_state_and_single_item_paging(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (at1, at2) = ("2026-12-20T10:00:00Z", "2026-12-21T10:00:00Z");
    let log = [
        ("t1", "u1", CREATE_R1),
        ("t2", "u1", CREATE_V1),
        ("t3", "u1", SCHED_1),
        ("t4", "u1", UNSCHEDULING_R1),
        ("t5", "u1", UNSCHED_R1),
        ("t6", "u1", SCHED_2),
        ("t7", "u1", PUB_R1),
    ];
    let lake = lake(pool, &connect, &log).await;
    let ver = ids(&["versions.r1.a"]).remove(0);
    let rel: ReleaseId = "r1".parse().unwrap();
    let full = page_all(&lake, &ver, 100).await;
    let summary: Vec<_> = full
        .iter()
        .map(|e| (e.txn.to_string(), e.kind.clone()))
        .collect();
    assert_eq!(
        summary,
        [
            (
                "t7".to_owned(),
                published(&ver, "t2", PublishCause::ReleaseSchedule)
            ),
            (
                "t6".to_owned(),
                sched(&rel, &ver, "t2", ScheduleState::Published, at2)
            ),
            ("t5".to_owned(), unsched(&rel, &ver, "t2")),
            (
                "t3".to_owned(),
                sched(&rel, &ver, "t2", ScheduleState::Unscheduled, at1)
            ),
            (
                "t2".to_owned(),
                K::CreateVersion {
                    version: ver.clone()
                }
            ),
        ]
    );
    let paged = page_all(&lake, &ver, 1).await;
    assert_eq!(paged, full);
}
