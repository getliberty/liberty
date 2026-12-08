//! Events from a log the document actions wrote (`CommitBody::Actions`):
//! the publish, unpublish and discard Studio sends, for a draft and for a
//! release version.

use std::num::NonZeroUsize;

use liberty_mutate::{Action, DeleteHistory};
use liberty_store::{DocumentEventKind as K, EventsRequest, PublishCause, ReadAccess};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::ids;
use crate::commit::fixture::Lake;

fn id(text: &str) -> liberty_core::DocumentId {
    text.parse().unwrap()
}

fn rev(txn: &str) -> liberty_core::Rev {
    txn.parse().unwrap()
}

fn publish(source: &str) -> Action {
    Action::Publish {
        source: id(source),
        published: id("a"),
        if_source_revision: None,
        if_published_revision: None,
    }
}

/// `(txn, kind)` of `shown`'s events, oldest first.
async fn events(lake: &Lake, shown: &str) -> Vec<(String, K)> {
    let request = EventsRequest {
        id: ids(&[shown]).remove(0),
        limit: NonZeroUsize::new(100).unwrap(),
        before: None,
    };
    let page = lake
        .store
        .document_events(&lake.ds, ReadAccess::All, &request)
        .await
        .unwrap();
    let mut events: Vec<_> = page
        .events
        .into_iter()
        .map(|e| (e.txn.to_string(), e.kind))
        .collect();
    events.reverse();
    events
}

/// create the draft, publish it, unpublish (the draft comes back), edit,
/// discard it (nothing left: the family is deleted).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn draft_actions_publish_unpublish_discard(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let draft = id("drafts.a");
    lake.commit("t1", r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    lake.act("t2", vec![publish("drafts.a")]).await.unwrap();
    let unpublish = Action::Unpublish {
        draft: draft.clone(),
        published: id("a"),
    };
    lake.act("t3", vec![unpublish]).await.unwrap();
    lake.commit("t4", r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#)
        .await
        .unwrap();
    let discard = Action::Discard {
        target: draft.clone(),
        history: DeleteHistory::Keep,
        if_revision: None,
    };
    lake.act("t5", vec![discard]).await.unwrap();
    lake.sequenced().await;
    let published = events(&lake, "a").await;
    assert_eq!(
        published,
        [
            (
                "t2".to_owned(),
                K::Publish {
                    version: draft.clone(),
                    version_revision: rev("t1"),
                    cause: PublishCause::Document,
                }
            ),
            (
                "t3".to_owned(),
                K::Unpublish {
                    version: draft.clone(),
                    version_revision: rev("t3"),
                }
            ),
            ("t5".to_owned(), K::DeleteGroup),
        ]
    );
    let drafts = events(&lake, "drafts.a").await;
    assert_eq!(
        drafts[0],
        ("t1".to_owned(), K::CreateVersion { version: draft })
    );
    assert_eq!(drafts[1..], published[..]);
}

/// A release version published by the publish action is a publish of that
/// version; discarding a draft beside a live document names its last edit.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn version_publish_and_discard_beside_a_live_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let version = id("versions.r1.a");
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"t"}},{"create":{"_id":"drafts.a","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    lake.act("t2", vec![publish("versions.r1.a")])
        .await
        .unwrap();
    lake.commit("t3", r#"[{"patch":{"id":"drafts.a","set":{"n":1}}}]"#)
        .await
        .unwrap();
    let discard = Action::Discard {
        target: id("drafts.a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    };
    lake.act("t4", vec![discard]).await.unwrap();
    lake.sequenced().await;
    assert_eq!(
        events(&lake, "versions.r1.a").await,
        [
            (
                "t1".to_owned(),
                K::CreateVersion {
                    version: version.clone()
                }
            ),
            (
                "t2".to_owned(),
                K::Publish {
                    version,
                    version_revision: rev("t1"),
                    cause: PublishCause::Release,
                }
            ),
        ]
    );
    assert_eq!(
        events(&lake, "drafts.a").await.last(),
        Some(&(
            "t4".to_owned(),
            K::DeleteVersion {
                version: id("drafts.a"),
                version_revision: rev("t3"),
            }
        ))
    );
}
