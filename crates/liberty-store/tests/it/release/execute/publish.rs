//! Atomicity and `commit_txn` family-lock integration tests for release
//! publish.

use std::time::Duration;

use liberty_core::{EvaluationMemory, Limits, api_version};
use liberty_mutate::{ArrayKeys, ReleaseAction, ReleaseError};
use liberty_store::{
    Author, CommitBody, CommitError, CommitMode, CommitRequest, ReleaseBatch, Store, StoreOptions,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_is_all_or_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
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
        "t-docs",
        r#"[
            {"create":{"_id":"versions.r1.a","_type":"post","title":"v1"}},
            {"create":{"_id":"versions.r1.b","_type":"post","title":"v2"}}
        ]"#,
    )
    .await
    .unwrap();

    // Wrong ifRevisionID fails before any document is published or deleted.
    let err = lake
        .release(
            "t-pub-bad-rev",
            vec![ReleaseAction::Publish {
                release: "r1".parse().unwrap(),
                if_revision: Some("wrong-rev".parse().unwrap()),
            }],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Release {
                index: 0,
                ref kind
            } if matches!(**kind, ReleaseError::RevisionMismatch { .. })
        ),
        "expected RevisionMismatch, got {err:?}"
    );
    assert!(lake.doc("a").await.is_none());
    assert!(lake.doc("b").await.is_none());
    assert!(lake.doc("versions.r1.a").await.is_some());
    assert!(lake.doc("versions.r1.b").await.is_some());
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("active")
    );

    // Corrupt `_system` on one version aborts the whole publish: neither `a` nor `b` changes.
    lake.mutate(
        "t-bad-sys",
        r#"[{"patch":{"id":"versions.r1.b","set":{"_system":"not-an-object"}}}]"#,
    )
    .await
    .unwrap();
    let err = lake
        .release(
            "t-pub-bad-version",
            vec![ReleaseAction::Publish {
                release: "r1".parse().unwrap(),
                if_revision: None,
            }],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Release {
                index: 0,
                ref kind
            } if matches!(**kind, ReleaseError::InvalidData { .. })
        ),
        "expected InvalidData, got {err:?}"
    );
    assert!(lake.doc("a").await.is_none());
    assert!(lake.doc("b").await.is_none());
    assert!(lake.doc("versions.r1.a").await.is_some());
    assert!(lake.doc("versions.r1.b").await.is_some());
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("active")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_guards_every_family_through_commit_txn(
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
            {"create":{"_id":"p1","_type":"post","title":"old"}},
            {"create":{"_id":"p2","_type":"post","title":"to-delete"}},
            {"create":{"_id":"versions.r1.p1","_type":"post","title":"new"}},
            {"create":{"_id":"versions.r1.p2","_type":"post","_system":{"delete":true}}}
        ]"#,
    )
    .await
    .unwrap();

    // Hold a conflicting exclusive advisory lock on `p1`'s family through `take_commit_locks`
    // in another connection to prove publish acquires the exact same commit_txn family lock.
    let mut blocker = lake.db.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN").execute(&mut *blocker).await.unwrap();
    sqlx::query("SELECT liberty_write.take_commit_locks($1, $2, '{}')")
        .bind(lake.ds.id)
        .bind(&["p1"][..])
        .execute(&mut *blocker)
        .await
        .unwrap();

    let mut short_write = Limits::DEFAULT.write;
    short_write.commit_lock_timeout = Duration::from_millis(120);
    short_write.commit_retries = 0;
    let blocked_options = StoreOptions {
        write: short_write,
        ..fixture::OPTIONS
    };
    let blocked_store = Store::from_pool(
        PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone()),
        blocked_options,
    )
    .unwrap();
    let blocked = blocked_store
        .commit(
            &lake.ds,
            CommitRequest {
                txn: "t-pub-blocked".parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Release(ReleaseBatch::new(vec![ReleaseAction::Publish {
                    release: "r1".parse().unwrap(),
                    if_revision: None,
                }])),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 2, 19),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: liberty_store::WriteGrants::allow_all(),
                selection_access: liberty_store::ReadAccess::All,
            },
        )
        .await;
    assert!(
        matches!(blocked, Err(CommitError::Conflict)),
        "publish must block on commit_txn's family lock, got {blocked:?}"
    );
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut *blocker)
        .await
        .unwrap();
    drop(blocker);

    // Once released, publish succeeds atomically.
    lake.release(
        "t-pub-ok",
        vec![ReleaseAction::Publish {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    assert_eq!(
        lake.doc("p1")
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("new")
    );
    assert!(lake.doc("p2").await.is_none());
    assert!(lake.doc("versions.r1.p1").await.is_none());
    assert!(lake.doc("versions.r1.p2").await.is_none());
    let rel = lake.doc("_.releases.r1").await.unwrap();
    assert_eq!(rel.get("state").and_then(Value::as_str), Some("published"));
    assert!(rel.get("publishedAt").and_then(Value::as_str).is_some());
}
