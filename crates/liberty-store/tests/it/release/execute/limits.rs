//! Concurrency tests enforcing `ReleaseLimits::max_releases_per_dataset`
//! across `Create`, `Unarchive`, and mixed batches via the Tier 2a advisory
//! lock (M5-R2 Senior Audit Blocker #2, SEC-14).

use std::sync::Arc;

use liberty_core::ReleaseLimits;
use liberty_mutate::{Patch, ReleaseAction, ReleaseError};
use liberty_store::CommitError;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Barrier;

use super::super::fixture::ReleaseLake;
use crate::fixture;

async fn active_release_count(lake: &ReleaseLake) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*)
           FROM public.documents
          WHERE dataset_id = $1
            AND id >= '_.releases.'
            AND id < '_.releases/'
            AND (body::jsonb ->> 'state') IN ('active', 'scheduled')",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_create_and_unarchive_respect_max_releases_limit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = ReleaseLimits {
        max_releases_per_dataset: Some(2),
        ..ReleaseLimits::DEFAULT
    };
    let lake = Arc::new(ReleaseLake::with_limits(pool, &connect, &fixture::OPTIONS, limits).await);

    // Seed: 1 active release (`r1`) + 1 archived release (`r2`). Active count = 1.
    lake.release(
        "t-c1",
        vec![
            ReleaseAction::Create {
                release: "r1".parse().unwrap(),
                metadata: None,
            },
            ReleaseAction::Create {
                release: "r2".parse().unwrap(),
                metadata: None,
            },
        ],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-v2",
        r#"[{"create":{"_id":"versions.r2.d1","_type":"post","title":"archived"}}]"#,
    )
    .await
    .unwrap();
    lake.release(
        "t-arch-r2",
        vec![ReleaseAction::Archive {
            release: "r2".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    lake.wait_sequenced().await;
    assert_eq!(active_release_count(&lake).await, 1);

    // Race `Create(r3)` against `Unarchive(r2)` with limit = 2: at most ONE may succeed.
    let barrier = Arc::new(Barrier::new(2));
    let (l1, b1) = (Arc::clone(&lake), Arc::clone(&barrier));
    let create_task = tokio::spawn(async move {
        b1.wait().await;
        l1.release(
            "t-create-r3",
            vec![ReleaseAction::Create {
                release: "r3".parse().unwrap(),
                metadata: None,
            }],
        )
        .await
    });
    let (l2, b2) = (Arc::clone(&lake), Arc::clone(&barrier));
    let unarchive_task = tokio::spawn(async move {
        b2.wait().await;
        l2.release(
            "t-unarch-r2",
            vec![ReleaseAction::Unarchive {
                release: "r2".parse().unwrap(),
                if_revision: None,
            }],
        )
        .await
    });

    let (r_create, r_unarch) = tokio::join!(create_task, unarchive_task);
    let results = [r_create.unwrap(), r_unarch.unwrap()];
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let limit_count = results
        .iter()
        .filter(|r| {
            matches!(
                r,
                Err(CommitError::Release { kind, .. })
                    if matches!(kind.as_ref(), ReleaseError::LimitExceeded { limit: 2 })
            )
        })
        .count();
    assert_eq!(
        ok_count, 1,
        "exactly one of Create/Unarchive must succeed: {results:?}"
    );
    assert_eq!(
        limit_count, 1,
        "loser must fail with LimitExceeded(2): {results:?}"
    );
    assert_eq!(active_release_count(&lake).await, 2);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_mixed_edit_create_and_create_respect_max_releases_limit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = ReleaseLimits {
        max_releases_per_dataset: Some(2),
        ..ReleaseLimits::DEFAULT
    };
    let lake = Arc::new(ReleaseLake::with_limits(pool, &connect, &fixture::OPTIONS, limits).await);

    // Seed 1 active release (`r1`). Limit = 2 allows only ONE more active release.
    lake.release(
        "t-c1",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let (l1, b1) = (Arc::clone(&lake), Arc::clone(&barrier));
    let mixed_task = tokio::spawn(async move {
        let patch: Patch =
            serde_json::from_str(r#"{"id":"_.releases.r1","set":{"metadata.title":"edited"}}"#)
                .unwrap();
        let patch = patch.into_compiled().unwrap();
        b1.wait().await;
        l1.release(
            "t-mixed",
            vec![
                ReleaseAction::Edit {
                    release: "r1".parse().unwrap(),
                    patch,
                    if_revision: None,
                },
                ReleaseAction::Create {
                    release: "r2".parse().unwrap(),
                    metadata: None,
                },
            ],
        )
        .await
    });
    let (l2, b2) = (Arc::clone(&lake), Arc::clone(&barrier));
    let create_task = tokio::spawn(async move {
        b2.wait().await;
        l2.release(
            "t-create-r3",
            vec![ReleaseAction::Create {
                release: "r3".parse().unwrap(),
                metadata: None,
            }],
        )
        .await
    });

    let (r_mixed, r_create) = tokio::join!(mixed_task, create_task);
    let results = [r_mixed.unwrap(), r_create.unwrap()];
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let limit_count = results
        .iter()
        .filter(|r| {
            matches!(
                r,
                Err(CommitError::Release { kind, .. })
                    if matches!(kind.as_ref(), ReleaseError::LimitExceeded { limit: 2 })
            )
        })
        .count();
    assert_eq!(ok_count, 1, "exactly one batch may succeed: {results:?}");
    assert_eq!(
        limit_count, 1,
        "loser must hit LimitExceeded(2): {results:?}"
    );
    assert_eq!(active_release_count(&lake).await, 2);
}
