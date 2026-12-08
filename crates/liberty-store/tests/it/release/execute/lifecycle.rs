//! Archive/unarchive history restoration and typed release limits tests.

use liberty_core::ReleaseLimits;
use liberty_mutate::{ReleaseAction, ReleaseError};
use liberty_store::CommitError;
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn archive_then_unarchive_restores_versions(pool: PgPoolOptions, connect: PgConnectOptions) {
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
        "t-v1",
        r#"[
            {"create":{"_id":"versions.r1.a","_type":"post","title":"alpha"}},
            {"create":{"_id":"versions.r1.b","_type":"post","title":"beta"}}
        ]"#,
    )
    .await
    .unwrap();
    lake.mutate(
        "t-v2",
        r#"[{"patch":{"id":"versions.r1.a","set":{"title":"alpha-v2"}}}]"#,
    )
    .await
    .unwrap();

    lake.release(
        "t-archive",
        vec![ReleaseAction::Archive {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    assert!(lake.doc("versions.r1.a").await.is_none());
    assert!(lake.doc("versions.r1.b").await.is_none());
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("archived")
    );

    // Immediately unarchive (without manually sleeping for the sequencer).
    lake.release(
        "t-unarchive",
        vec![ReleaseAction::Unarchive {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();

    let rel = lake.doc("_.releases.r1").await.unwrap();
    assert_eq!(rel.get("state").and_then(Value::as_str), Some("active"));
    assert!(rel.get("finalDocumentStates").is_none());
    let a = lake
        .doc("versions.r1.a")
        .await
        .expect("versions.r1.a must be restored");
    let b = lake
        .doc("versions.r1.b")
        .await
        .expect("versions.r1.b must be restored");
    assert_eq!(a.get("title").and_then(Value::as_str), Some("alpha-v2"));
    assert_eq!(b.get("title").and_then(Value::as_str), Some("beta"));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn release_limit_is_typed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ReleaseLimits {
        max_releases_per_dataset: Some(2),
        max_versions_per_release: 2,
        ..ReleaseLimits::DEFAULT
    };
    let lake = ReleaseLake::with_limits(pool, &connect, &fixture::OPTIONS, limits).await;

    for r in ["r1", "r2"] {
        lake.release(
            &format!("t-create-{r}"),
            vec![ReleaseAction::Create {
                release: r.parse().unwrap(),
                metadata: None,
            }],
        )
        .await
        .unwrap();
    }
    let err = lake
        .release(
            "t-create-r3",
            vec![ReleaseAction::Create {
                release: "r3".parse().unwrap(),
                metadata: None,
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
            } if **kind == ReleaseError::LimitExceeded { limit: 2 }
        ),
        "expected ReleaseError::LimitExceeded(2), got {err:?}"
    );

    // Archiving r2 frees a slot so r3 succeeds.
    lake.release(
        "t-archive-r2",
        vec![ReleaseAction::Archive {
            release: "r2".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    lake.release(
        "t-create-r3-ok",
        vec![ReleaseAction::Create {
            release: "r3".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();

    // Exceeding max_versions_per_release returns typed LimitExceeded on publish.
    lake.mutate(
        "t-3-versions",
        r#"[
            {"create":{"_id":"versions.r1.d1","_type":"post"}},
            {"create":{"_id":"versions.r1.d2","_type":"post"}},
            {"create":{"_id":"versions.r1.d3","_type":"post"}}
        ]"#,
    )
    .await
    .unwrap();
    let err = lake
        .release(
            "t-pub-too-many",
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
            } if **kind == ReleaseError::LimitExceeded { limit: 2 }
        ),
        "expected version LimitExceeded(2), got {err:?}"
    );
}
