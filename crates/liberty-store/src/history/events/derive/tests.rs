//! One test per event a document or version action or a plain mutation
//! produces, the id each shows under, and paging.

use std::num::NonZeroUsize;

use liberty_core::{DocumentId, Rev, Timestamp};

use super::super::model::{EventsPage, EventsRequest};
use super::*;
use crate::log::Seq;

/// What a test transaction did to a document; a deletion's last `_rev` is
/// its `prev`.
#[derive(Clone, Copy)]
enum Did {
    Created,
    Updated,
    Deleted,
}

/// The writes of one transaction `seq` (txn `t<seq>`): `(id, prev, did)`.
fn txn(seq: u64, docs: &[(&str, Option<u64>, Did)]) -> Vec<FamilyWrite> {
    docs.iter()
        .map(|&(id, prev, did)| FamilyWrite {
            seq: Seq::from(seq),
            txn: format!("t{seq}").parse().unwrap(),
            committed_at: Timestamp::from_micros(i64::try_from(seq).unwrap()).unwrap(),
            author: Some("u1".to_owned()),
            id: id.parse().unwrap(),
            change: match did {
                Did::Created => Change::Created,
                Did::Updated => Change::Updated {
                    previous: rev(prev.expect("an updated document existed")),
                },
                Did::Deleted => Change::Deleted {
                    last: rev(prev.expect("a deleted document existed")),
                },
            },
        })
        .collect()
}

fn rev(seq: u64) -> Rev {
    format!("t{seq}").parse().unwrap()
}

fn id(text: &str) -> DocumentId {
    text.parse().unwrap()
}

/// `(seq, kind)` of the events `shown` lists, oldest first.
fn events(shown: &str, txns: &[Vec<FamilyWrite>]) -> Vec<(u64, DocumentEventKind)> {
    let writes: Vec<FamilyWrite> = txns.concat();
    document_events(&id(shown), &writes)
        .into_iter()
        .map(|event| (event.seq.get(), event.kind))
        .collect()
}

use Did::{Created, Deleted, Updated};
use DocumentEventKind as K;

/// create (draft), edit, publish, edit, unpublish, discard; then a
/// live create, a live update and a delete of the whole family.
fn lifecycle() -> Vec<Vec<FamilyWrite>> {
    vec![
        txn(1, &[("drafts.a", None, Created)]),
        txn(2, &[("drafts.a", Some(1), Updated)]),
        txn(3, &[("a", None, Created), ("drafts.a", Some(2), Deleted)]),
        txn(4, &[("drafts.a", None, Created)]),
        txn(5, &[("a", Some(3), Deleted)]),
        txn(6, &[("drafts.a", Some(4), Deleted)]),
        txn(7, &[("a", None, Created)]),
        txn(8, &[("a", Some(7), Updated)]),
        txn(9, &[("drafts.a", None, Created)]),
        txn(
            10,
            &[("a", Some(8), Deleted), ("drafts.a", Some(9), Deleted)],
        ),
    ]
}

#[test]
fn events_create_edit_publish_unpublish_delete() {
    let draft = id("drafts.a");
    let published = [
        (
            3,
            K::Publish {
                version: draft.clone(),
                version_revision: rev(2),
                cause: PublishCause::Document,
            },
        ),
        (
            5,
            K::Unpublish {
                version: draft.clone(),
                version_revision: rev(4),
            },
        ),
        (6, K::DeleteGroup),
        (7, K::CreateLive),
        (8, K::UpdateLive),
        (10, K::DeleteGroup),
    ];
    assert_eq!(events("a", &lifecycle()), published);
    let drafts = [
        (
            1,
            K::CreateVersion {
                version: draft.clone(),
            },
        ),
        (
            3,
            K::Publish {
                version: draft.clone(),
                version_revision: rev(2),
                cause: PublishCause::Document,
            },
        ),
        (
            4,
            K::CreateVersion {
                version: draft.clone(),
            },
        ),
        (
            5,
            K::Unpublish {
                version: draft.clone(),
                version_revision: rev(4),
            },
        ),
        (6, K::DeleteGroup),
        (
            9,
            K::CreateVersion {
                version: draft.clone(),
            },
        ),
        (10, K::DeleteGroup),
    ];
    assert_eq!(events("drafts.a", &lifecycle()), drafts);
}

/// Unpublish with no draft: the draft is created from the published
/// document in the same transaction, and the unpublish names it.
#[test]
fn unpublish_creating_the_draft_is_one_event() {
    let txns = [
        txn(1, &[("a", None, Created)]),
        txn(2, &[("a", Some(1), Deleted), ("drafts.a", None, Created)]),
    ];
    let unpublish = K::Unpublish {
        version: id("drafts.a"),
        version_revision: rev(2),
    };
    assert_eq!(
        events("a", &txns),
        [(1, K::CreateLive), (2, unpublish.clone())]
    );
    assert_eq!(events("drafts.a", &txns), [(2, unpublish)]);
}

/// A discarded draft beside a live published document is a version
/// deletion naming its last edit's revision (Studio's `removeDupes`,
/// OQ-16); discarding the last member with nothing published deletes the
/// family (S/core/store/events/types.ts).
#[test]
fn a_discard_names_the_last_edit_or_deletes_the_family() {
    let txns = [
        txn(1, &[("a", None, Created)]),
        txn(2, &[("drafts.a", None, Created)]),
        txn(3, &[("drafts.a", Some(2), Updated)]),
        txn(4, &[("drafts.a", Some(3), Deleted)]),
        txn(
            5,
            &[("a", Some(1), Deleted), ("versions.r1.a", None, Created)],
        ),
        txn(6, &[("versions.r1.a", Some(5), Deleted)]),
    ];
    let discard = K::DeleteVersion {
        version: id("drafts.a"),
        version_revision: rev(3),
    };
    assert_eq!(events("drafts.a", &txns)[1], (4, discard));
    assert_eq!(events("a", &txns).last(), Some(&(6, K::DeleteGroup)));
    assert_eq!(
        events("versions.r1.a", &txns).last(),
        Some(&(6, K::DeleteGroup))
    );
}

#[test]
fn events_version_ids_carry_release_id() {
    let version = id("versions.r1.a");
    let txns = [
        txn(1, &[("versions.r1.a", None, Created)]),
        txn(
            2,
            &[("a", None, Created), ("versions.r1.a", Some(1), Deleted)],
        ),
    ];
    let publish = K::Publish {
        version: version.clone(),
        version_revision: rev(1),
        cause: PublishCause::Release,
    };
    assert_eq!(
        events("versions.r1.a", &txns),
        [
            (
                1,
                K::CreateVersion {
                    version: version.clone()
                }
            ),
            (2, publish.clone())
        ]
    );
    assert_eq!(events("a", &txns), [(2, publish)]);
    assert!(
        matches!(version.variant(), DocumentVariant::Version(release) if release.as_str() == "r1")
    );
}

#[test]
fn events_request_id_is_the_shown_id() {
    // A version's writes are not the draft's events, and the reverse.
    let txns = [
        txn(1, &[("drafts.a", None, Created)]),
        txn(2, &[("versions.r1.a", None, Created)]),
    ];
    assert_eq!(
        events("drafts.a", &txns),
        [(
            1,
            K::CreateVersion {
                version: id("drafts.a")
            }
        )]
    );
    let version = K::CreateVersion {
        version: id("versions.r1.a"),
    };
    assert_eq!(events("versions.r1.a", &txns), [(2, version)]);
    assert_eq!(events("a", &txns), []);
}

/// Cuts a page from `events` (oldest first), newest first — pure reference
/// helper used to verify cursor semantics against [`EventDeriver`].
fn page(mut events: Vec<DocumentEvent>, request: &EventsRequest) -> EventsPage {
    events.reverse();
    let start = request.before.map_or(0, |before| {
        events.partition_point(|event| event.seq >= before)
    });
    let end = start.saturating_add(request.limit.get()).min(events.len());
    let next = (end < events.len()).then(|| events[end - 1].seq);
    events.truncate(end);
    events.drain(..start);
    EventsPage { events, next }
}

#[test]
fn events_newest_first_with_next_cursor() {
    let writes: Vec<FamilyWrite> = lifecycle().concat();
    let all = document_events(&id("drafts.a"), &writes);
    let request = |before| EventsRequest {
        id: id("drafts.a"),
        limit: NonZeroUsize::new(3).unwrap(),
        before,
    };
    let seqs = |page: &EventsPage| page.events.iter().map(|e| e.seq.get()).collect::<Vec<_>>();
    let first = page(all.clone(), &request(None));
    assert_eq!(seqs(&first), [10, 9, 6]);
    assert_eq!(first.next, Some(Seq::from(6)));
    let second = page(all.clone(), &request(first.next));
    assert_eq!(seqs(&second), [5, 4, 3]);
    let last = page(all, &request(Some(Seq::from(3))));
    assert_eq!(seqs(&last), [1]);
    assert_eq!(last.next, None, "the last page has no cursor");
}
