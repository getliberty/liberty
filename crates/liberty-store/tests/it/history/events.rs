//! Document events derived from committed mutations (actions log the
//! mutations they expand into, so these are the shapes they leave).

use std::num::NonZeroUsize;

use liberty_store::{DocumentEventKind as K, EventsRequest, PublishCause, ReadAccess, Seq};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{ids, lake};
use crate::commit::fixture::Lake;

/// create draft, edit, publish, unpublish (draft re-created), edit,
/// publish again, delete the family.
const LIFE: &[(&str, &str, &str)] = &[
    (
        "t1",
        "u1",
        r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#,
    ),
    ("t2", "u1", r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#),
    (
        "t3",
        "u1",
        r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t","n":2}}]"#,
    ),
    (
        "t4",
        "u2",
        r#"[{"delete":{"id":"a"}},{"create":{"_id":"drafts.a","_type":"t","n":2}}]"#,
    ),
    ("t5", "u2", r#"[{"patch":{"id":"drafts.a","set":{"n":3}}}]"#),
    (
        "t6",
        "u2",
        r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t","n":3}}]"#,
    ),
    ("t7", "u1", r#"[{"delete":{"id":"a"}}]"#),
];

async fn events(lake: &Lake, id: &str, access: ReadAccess) -> Vec<(String, K)> {
    let request = EventsRequest {
        id: ids(&[id]).remove(0),
        limit: NonZeroUsize::new(100).unwrap(),
        before: None,
    };
    let page = lake
        .store
        .document_events(&lake.ds, access, &request)
        .await
        .unwrap();
    assert_eq!(page.next, None);
    page.events
        .into_iter()
        .map(|e| (e.txn.to_string(), e.kind))
        .collect()
}

fn rev(txn: &str) -> liberty_core::Rev {
    txn.parse().unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_follow_the_committed_lifecycle(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LIFE).await;
    let draft = ids(&["drafts.a"]).remove(0);
    let published = events(&lake, "a", ReadAccess::All).await;
    let kinds: Vec<_> = published
        .iter()
        .map(|(txn, kind)| (txn.as_str(), kind.clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("t7", K::DeleteGroup),
            (
                "t6",
                K::Publish {
                    version: draft.clone(),
                    version_revision: rev("t5"),
                    cause: PublishCause::Document,
                }
            ),
            (
                "t4",
                K::Unpublish {
                    version: draft.clone(),
                    version_revision: rev("t4")
                }
            ),
            (
                "t3",
                K::Publish {
                    version: draft.clone(),
                    version_revision: rev("t2"),
                    cause: PublishCause::Document,
                }
            ),
        ]
    );
    let drafts = events(&lake, "drafts.a", ReadAccess::All).await;
    let txns: Vec<_> = drafts.iter().map(|(txn, _)| txn.as_str()).collect();
    assert_eq!(txns, ["t6", "t4", "t3", "t1"]);
    assert_eq!(drafts[3].1, K::CreateVersion { version: draft });
}

/// The last write of a document is read from its effect: a discard that
/// nothing followed is a deletion (of the whole family, as nothing else
/// exists).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_final_discard_is_a_deletion(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(
        pool,
        &connect,
        &[
            ("t1", "u1", r#"[{"create":{"_id":"drafts.a","_type":"t"}}]"#),
            ("t2", "u1", r#"[{"delete":{"id":"drafts.a"}}]"#),
        ],
    )
    .await;
    let draft = ids(&["drafts.a"]).remove(0);
    assert_eq!(
        events(&lake, "drafts.a", ReadAccess::All).await,
        [
            ("t2".to_owned(), K::DeleteGroup),
            ("t1".to_owned(), K::CreateVersion { version: draft }),
        ]
    );
}

/// The shown id's own guard: a family delete that took the draft with it
/// names no version, so only the id check keeps it from an anonymous
/// caller asking for the draft (review W13 S3).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn anonymous_never_reads_a_draft_s_events(pool: PgPoolOptions, connect: PgConnectOptions) {
    let log = [
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"drafts.a","_type":"t"}}]"#,
        ),
        (
            "t2",
            "u1",
            r#"[{"delete":{"id":"a"}},{"delete":{"id":"drafts.a"}}]"#,
        ),
    ];
    let lake = lake(pool, &connect, &log).await;
    let admin = events(&lake, "drafts.a", ReadAccess::All).await;
    assert_eq!(admin[0], ("t2".to_owned(), K::DeleteGroup));
    assert_eq!(
        events(&lake, "drafts.a", ReadAccess::PublicRootIds)
            .await
            .len(),
        0
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_hide_what_access_hides(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, &connect, LIFE).await;
    assert_eq!(
        events(&lake, "drafts.a", ReadAccess::PublicRootIds)
            .await
            .len(),
        0
    );
    let public = events(&lake, "a", ReadAccess::PublicRootIds).await;
    assert_eq!(
        public,
        [("t7".to_owned(), K::DeleteGroup)],
        "no event naming a draft"
    );
    let request = EventsRequest {
        id: ids(&["a"]).remove(0),
        limit: NonZeroUsize::new(2).unwrap(),
        before: Some(Seq::from(7)),
    };
    let page = lake
        .store
        .document_events(&lake.ds, ReadAccess::All, &request)
        .await
        .unwrap();
    let txns: Vec<_> = page.events.iter().map(|e| e.txn.to_string()).collect();
    assert_eq!(txns, ["t6", "t4"]);
    assert_eq!(page.next, Some(Seq::from(4)));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn document_events_scan_cap_bounds_work_and_returns_valid_continuation_cursor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_core::{HistoryLimits, Limits};
    use liberty_store::{Store, StoreOptions};

    let mut txns: Vec<(String, String)> = vec![(
        "t0".to_owned(),
        r#"[{"create":{"_id":"drafts.a","_type":"t","n":0}}]"#.to_owned(),
    )];
    for i in 1..=10 {
        txns.push((
            format!("t{i}"),
            format!(r#"[{{"patch":{{"id":"drafts.a","set":{{"n":{i}}}}}}}]"#),
        ));
    }
    let refs: Vec<(&str, &str, &str)> = txns
        .iter()
        .map(|(t, m)| (t.as_str(), "u1", m.as_str()))
        .collect();
    let lake = lake(pool.clone(), &connect, &refs).await;

    // Re-open store over the same DB with a tight document-event scan budget (4 rows/page).
    let bounded_options = StoreOptions {
        history: HistoryLimits {
            max_document_event_scan_rows: NonZeroUsize::new(4).unwrap(),
            ..Limits::DEFAULT.history
        },
        ..StoreOptions::TEST
    };
    let bounded_store = Store::from_pool(pool.connect_lazy_with(connect), bounded_options).unwrap();

    let draft = ids(&["drafts.a"]).remove(0);
    let mut cursor = None;
    let mut pages = 0usize;
    let mut collected = Vec::new();
    let mut prev_cursor: Option<Seq> = None;
    loop {
        let page = bounded_store
            .document_events(
                &lake.ds,
                ReadAccess::All,
                &EventsRequest {
                    id: draft.clone(),
                    limit: NonZeroUsize::new(10).unwrap(),
                    before: cursor,
                },
            )
            .await
            .unwrap();
        pages += 1;
        if pages == 1 {
            assert!(
                page.events.is_empty(),
                "first page must stop at max_scan_rows=4 before reaching t0: {:?}",
                page.events
            );
            assert!(
                page.next.is_some(),
                "first page must return a continuation cursor when stopped by scan cap"
            );
        }
        collected.extend(page.events);
        if let (Some(prev), Some(next)) = (prev_cursor, page.next) {
            assert!(
                next < prev,
                "continuation cursor must strictly decrease: {next:?} < {prev:?}"
            );
        }
        prev_cursor = page.next;
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
        assert!(pages <= 10, "scan pagination must make forward progress");
    }

    assert!(
        pages >= 3,
        "expected scan cap (4 rows/page) over 11 writes to split across >= 3 pages, got {pages}"
    );
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].txn.to_string(), "t0");
    assert_eq!(collected[0].kind, K::CreateVersion { version: draft });
}
