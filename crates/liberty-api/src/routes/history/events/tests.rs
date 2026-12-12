//! The store's events as Studio reads them.

use liberty_core::Timestamp;
use serde_json::{Value, json};

use super::*;

fn event(seq: u64, txn: &str, kind: DocumentEventKind) -> DocumentEvent {
    DocumentEvent {
        seq: Seq::from(seq),
        txn: txn.parse().unwrap(),
        committed_at: Timestamp::from_micros(1_000_000).unwrap(),
        author: Some("u1".to_owned()),
        kind,
    }
}

fn id(text: &str) -> DocumentId {
    text.parse().unwrap()
}

fn json_of(shown: &str, page: EventsPage) -> Value {
    serde_json::to_value(response(&id(shown), page)).unwrap()
}

#[test]
fn publish_and_create_read_as_studio_mocks_them() {
    let page = EventsPage {
        events: vec![
            event(
                2,
                "tx2",
                DocumentEventKind::Publish {
                    version: id("drafts.a"),
                    version_revision: "tx1".parse().unwrap(),
                    cause: StorePublishCause::Document,
                },
            ),
            event(
                1,
                "tx1",
                DocumentEventKind::CreateVersion {
                    version: id("drafts.a"),
                },
            ),
        ],
        next: None,
    };
    let time = "1970-01-01T00:00:01.000000Z";
    assert_eq!(
        json_of("drafts.a", page),
        json!({"events": {"drafts.a": [
            {"type": "publishDocumentVersion", "timestamp": time, "author": "u1",
             "documentId": "a", "revisionId": "tx2", "versionId": "drafts.a",
             "versionRevisionId": "tx1", "publishCause": "document.publish"},
            {"type": "createDocumentVersion", "timestamp": time, "author": "u1",
             "documentId": "a", "versionId": "drafts.a", "versionRevisionId": "tx1"}
        ]}, "nextCursor": ""})
    );
}

#[test]
fn events_version_ids_carry_release_id() {
    let page = EventsPage {
        events: vec![event(
            7,
            "tx7",
            DocumentEventKind::CreateVersion {
                version: id("versions.r1.a"),
            },
        )],
        next: Some(Seq::from(7)),
    };
    let body = json_of("versions.r1.a", page);
    assert_eq!(body["events"]["versions.r1.a"][0]["releaseId"], "r1");
    assert_eq!(body["events"]["versions.r1.a"][0]["documentId"], "a");
    assert_eq!(body["nextCursor"], "7");
    assert_eq!(
        parse_events_field::<u64>("7", "nextCursor", BadRequestKind::HttpBadRequest)
            .map(Seq::from)
            .unwrap(),
        Seq::from(7)
    );
    assert!(parse_events_field::<u64>("x", "nextCursor", BadRequestKind::HttpBadRequest).is_err());
}

/// A release version's publish names its release and the release cause,
/// and no `versionRevisionId` (types.ts: "only available when it was
/// triggered by Publish action"), so Studio's `@release:<id>` resolves
/// (resolveRevisions.ts).
#[test]
fn a_release_version_publish_names_its_release() {
    let published = event(
        2,
        "tx2",
        DocumentEventKind::Publish {
            version: id("versions.r1.a"),
            version_revision: "tx1".parse().unwrap(),
            cause: StorePublishCause::Release,
        },
    );
    let body = json_of(
        "a",
        EventsPage {
            events: vec![published],
            next: None,
        },
    );
    let publish = &body["events"]["a"][0];
    assert_eq!(publish["releaseId"], "r1");
    assert_eq!(publish["publishCause"], "release.publish");
    assert!(publish.get("versionRevisionId").is_none(), "{publish}");
}

/// A discard names the discarded version's last edit (OQ-16, Studio's
/// `removeDupes`), not the deleting transaction.
#[test]
fn a_discard_names_the_last_edit() {
    let discard = event(
        4,
        "tx4",
        DocumentEventKind::DeleteVersion {
            version: id("drafts.a"),
            version_revision: "tx3".parse().unwrap(),
        },
    );
    let body = json_of(
        "drafts.a",
        EventsPage {
            events: vec![discard],
            next: None,
        },
    );
    assert_eq!(body["events"]["drafts.a"][0]["versionRevisionId"], "tx3");
}

#[test]
fn an_import_without_author_is_the_system() {
    let mut imported = event(1, "tx1", DocumentEventKind::CreateLive);
    imported.author = None;
    let body = json_of(
        "a",
        EventsPage {
            events: vec![imported],
            next: None,
        },
    );
    assert_eq!(body["events"]["a"][0]["author"], SYSTEM_IDENTITY);
    assert_eq!(body["events"]["a"][0]["revisionId"], "tx1");
}

#[test]
fn schedule_unschedule_and_scheduled_publish_match_studio_wire_shapes() {
    let rel: liberty_core::ReleaseId = "r1".parse().unwrap();
    let ver = id("versions.r1.a");
    let publish_at: Timestamp = "2026-12-20T10:00:00Z".parse().unwrap();
    let page = EventsPage {
        events: vec![
            event(
                4,
                "tx4",
                DocumentEventKind::Publish {
                    version: ver.clone(),
                    version_revision: "tx1".parse().unwrap(),
                    cause: StorePublishCause::ReleaseSchedule,
                },
            ),
            event(
                3,
                "tx3",
                DocumentEventKind::UnscheduleVersion {
                    release: rel.clone(),
                    version: ver.clone(),
                    version_revision: "tx1".parse().unwrap(),
                },
            ),
            event(
                2,
                "tx2",
                DocumentEventKind::ScheduleVersion {
                    release: rel,
                    version: ver,
                    version_revision: "tx1".parse().unwrap(),
                    state: StoreScheduleState::Published,
                    publish_at,
                },
            ),
        ],
        next: None,
    };
    let body = json_of("versions.r1.a", page);
    let items = body["events"]["versions.r1.a"].as_array().unwrap();
    assert_eq!(items[0]["type"], "publishDocumentVersion");
    assert_eq!(items[0]["publishCause"], "release.schedule");
    assert_eq!(items[0]["releaseId"], "r1");
    assert!(items[0].get("versionRevisionId").is_none());
    assert_eq!(items[1]["type"], "unscheduleDocumentVersion");
    assert_eq!(items[1]["releaseId"], "r1");
    assert_eq!(items[1]["versionRevisionId"], "tx1");
    assert_eq!(items[2]["type"], "scheduleDocumentVersion");
    assert_eq!(items[2]["state"], "published");
    assert_eq!(items[2]["publishAt"], "2026-12-20T10:00:00.000000Z");
}
