//! Full release lifecycle classification and multi-document cursor pagination.

use http::StatusCode;
use liberty_core::{DatasetScope, ReleaseId, Timestamp};
use liberty_mutate::ReleaseAction;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BASE, commit_release};
use crate::grants_read::fixture::GrantEnv;
use crate::history::m5::{commit_muts, wait_sequenced};

#[sqlx::test]
async fn full_lifecycle_and_cursor_pagination(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let ds = env
        .store
        .dataset(&DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        })
        .await
        .unwrap();
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect.clone());
    let rel: ReleaseId = "r1".parse().unwrap();
    let publish_at: Timestamp = "2030-06-01T12:00:00Z".parse().unwrap();

    commit_release(
        &env.store,
        &ds,
        "t1",
        "u1",
        ReleaseAction::Create {
            release: rel.clone(),
            metadata: None,
        },
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t2",
        "u1",
        r#"[
            {"create":{"_id":"versions.r1.post-1","_type":"post","title":"v1"}},
            {"create":{"_id":"versions.r1.author-1","_type":"author","name":"Alice"}}
        ]"#,
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t3",
        "u1",
        r#"[{"patch":{"id":"versions.r1.post-1","set":{"title":"v2"}}}]"#,
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t4",
        "u2",
        r#"[{"delete":{"id":"versions.r1.author-1"}}]"#,
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t5",
        "u1",
        ReleaseAction::Archive {
            release: rel.clone(),
            if_revision: None,
        },
    )
    .await;
    wait_sequenced(&db).await;
    commit_release(
        &env.store,
        &ds,
        "t6",
        "u2",
        ReleaseAction::Unarchive {
            release: rel.clone(),
            if_revision: None,
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t7",
        "u1",
        ReleaseAction::Schedule {
            release: rel.clone(),
            publish_at,
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t8",
        "u2",
        ReleaseAction::Unschedule {
            release: rel.clone(),
            if_revision: None,
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t9",
        "u1",
        ReleaseAction::Publish {
            release: rel.clone(),
            if_revision: None,
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t10",
        "u2",
        ReleaseAction::Delete {
            release: rel,
            if_revision: None,
        },
    )
    .await;
    wait_sequenced(&db).await;

    let (status, full) = env
        .get_json(&format!("{BASE}/r1?limit=50"), Some(&env.admin_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{full}");
    assert_eq!(full["nextCursor"], "");
    let events = full["events"].as_array().unwrap();
    let types: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        vec![
            "publishRelease",
            "unscheduleRelease",
            "scheduleRelease",
            "unarchiveRelease",
            "archiveRelease",
            "discardDocumentFromRelease",
            "addDocumentToRelease",
            "addDocumentToRelease",
            "createRelease",
        ],
        "exact Studio event sequence: {full}"
    );

    assert_eq!(events[0]["releaseName"], "r1");
    assert_eq!(events[0]["author"], "u1");
    assert_eq!(events[2]["publishAt"], "2030-06-01T12:00:00.000000Z");
    assert_eq!(events[5]["documentId"], "author-1");
    assert_eq!(events[5]["documentType"], "author");
    assert_eq!(events[5]["versionId"], "versions.r1.author-1");
    assert_eq!(events[5]["versionRevisionId"], "t2");
    assert_eq!(events[5]["author"], "u2");
    assert_eq!(events[6]["documentId"], "post-1");
    assert_eq!(events[6]["documentType"], "post");
    assert_eq!(events[6]["versionId"], "versions.r1.post-1");
    assert_eq!(events[6]["revisionId"], "t2");
    assert_eq!(events[6]["versionRevisionId"], "t2");
    assert_eq!(events[7]["documentId"], "author-1");
    assert_eq!(events[7]["documentType"], "author");

    let mut paged: Vec<Value> = Vec::new();
    let mut cursor = String::new();
    for _ in 0..10 {
        let url = if cursor.is_empty() {
            format!("{BASE}/r1?limit=2")
        } else {
            format!("{BASE}/r1?limit=2&nextCursor={cursor}")
        };
        let (st, page) = env.get_json(&url, Some(&env.admin_token)).await;
        assert_eq!(st, StatusCode::OK, "{page}");
        let items = page["events"].as_array().unwrap();
        assert!(items.len() <= 2);
        paged.extend(items.iter().cloned());
        cursor = page["nextCursor"].as_str().unwrap().to_owned();
        if cursor.is_empty() {
            break;
        }
    }
    assert!(cursor.is_empty(), "pagination should terminate");
    assert_eq!(paged, *events, "paginated events must match full list");
}
