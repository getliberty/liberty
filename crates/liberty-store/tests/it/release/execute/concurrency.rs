//! Concurrent version edits and single-transaction log events for release
//! publish.

use std::collections::BTreeSet;
use std::sync::Arc;

use liberty_mutate::ReleaseAction;
use liberty_store::{CommitError, Seq};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Barrier;

use super::super::fixture::ReleaseLake;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_version_edit_during_publish(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Arc::new(ReleaseLake::new(pool, &connect).await);
    lake.release(
        "t-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-seed",
        r#"[{"create":{"_id":"versions.r1.d1","_type":"post","title":"initial"}}]"#,
    )
    .await
    .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let lake_pub = Arc::clone(&lake);
    let b_pub = Arc::clone(&barrier);
    let pub_task = tokio::spawn(async move {
        b_pub.wait().await;
        lake_pub
            .release(
                "t-publish",
                vec![ReleaseAction::Publish {
                    release: "r1".parse().unwrap(),
                    if_revision: None,
                }],
            )
            .await
    });

    let lake_edit = Arc::clone(&lake);
    let b_edit = Arc::clone(&barrier);
    let edit_task = tokio::spawn(async move {
        b_edit.wait().await;
        lake_edit
            .mutate(
                "t-edit",
                r#"[{"patch":{"id":"versions.r1.d1","set":{"title":"edited"}}}]"#,
            )
            .await
    });

    let (pub_res, edit_res) = tokio::join!(pub_task, edit_task);
    let pub_res = pub_res.unwrap();
    let edit_res = edit_res.unwrap();
    assert!(pub_res.is_ok(), "publish must succeed: {pub_res:?}");

    let published = lake.doc("d1").await.expect("d1 must be published");
    assert!(
        lake.doc("versions.r1.d1").await.is_none(),
        "version must be deleted after publish"
    );
    match edit_res {
        Ok(_) => {
            assert_eq!(
                published.get("title").and_then(Value::as_str),
                Some("edited"),
                "edit succeeded before publish but was lost"
            );
        }
        Err(CommitError::Conflict | CommitError::Mutation(_)) => {
            assert_eq!(
                published.get("title").and_then(Value::as_str),
                Some("initial")
            );
        }
        Err(other) => panic!("unexpected edit error: {other:?}"),
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_emits_one_transaction_with_every_document_event(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release(
        "t-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-seed",
        r#"[
            {"create":{"_id":"versions.r1.d1","_type":"post","title":"one"}},
            {"create":{"_id":"versions.r1.d2","_type":"post","title":"two"}},
            {"create":{"_id":"versions.r1.d3","_type":"post","title":"three"}}
        ]"#,
    )
    .await
    .unwrap();
    lake.wait_sequenced().await;
    let before = lake.store.log_head(&lake.ds).await.unwrap();

    lake.release(
        "t-pub",
        vec![ReleaseAction::Publish {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    lake.wait_sequenced().await;

    let entries = lake.store.log_since(&lake.ds, before, 10).await.unwrap();
    assert_eq!(entries.len(), 1, "publish must emit exactly ONE log entry");
    let entry = &entries[0];
    assert_eq!(entry.txn.as_str(), "t-pub");
    let ids: BTreeSet<String> = entry.documents.iter().map(|d| d.id.to_string()).collect();
    let expected: BTreeSet<String> = [
        "_.releases.r1",
        "d1",
        "d2",
        "d3",
        "versions.r1.d1",
        "versions.r1.d2",
        "versions.r1.d3",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(ids, expected);
    assert!(entry.seq > Seq::ORIGIN);
}
