//! A release commit (Tier 2a limit lock) and a guarded version write
//! (scheduled-release lock targets) whose locks time out: a conflict, or
//! the C2 answer when the transaction id is taken; the id of a refused
//! commit stays free. Human review: transactions and concurrency.

use std::time::{Duration, Instant};

use liberty_core::ReleaseLimits;
use liberty_mutate::ReleaseAction;
use liberty_store::CommitError;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use crate::fixture;
use crate::gate::hold_dataset_lock;

fn create(release: &str) -> Vec<ReleaseAction> {
    vec![ReleaseAction::Create {
        release: release.parse().unwrap(),
        metadata: None,
    }]
}

async fn limited(pool: PgPoolOptions, connect: &PgConnectOptions) -> ReleaseLake {
    let limits = ReleaseLimits {
        max_releases_per_dataset: Some(5),
        ..ReleaseLimits::DEFAULT
    };
    ReleaseLake::with_limits(pool, connect, &fixture::OPTIONS, limits).await
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_limit_lock_timeout_answers_conflict_or_the_taken_id(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = limited(pool, &connect).await;
    lake.release("t-seed", create("r0")).await.unwrap();
    let holder = hold_dataset_lock(&connect, lake.ds.id).await;
    let start = Instant::now();
    let fresh = lake.release("t-new", create("r1")).await;
    assert!(matches!(fresh, Err(CommitError::Conflict)), "{fresh:?}");
    let taken = lake.release("t-seed", create("r2")).await;
    assert!(
        matches!(taken, Err(CommitError::TransactionExists)),
        "{taken:?}"
    );
    assert!(start.elapsed() >= Duration::from_secs(4));
    drop(holder);
    lake.release("t-new", create("r1")).await.unwrap();
    assert!(lake.doc("_.releases.r1").await.is_some());
    assert!(lake.doc("_.releases.r2").await.is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_limited_release_with_a_taken_id_is_refused_before_its_lock(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = limited(pool, &connect).await;
    lake.release("t-seed", create("r0")).await.unwrap();
    let taken = lake.release("t-seed", create("r1")).await;
    assert!(
        matches!(taken, Err(CommitError::TransactionExists)),
        "{taken:?}"
    );
    assert!(lake.doc("_.releases.r1").await.is_none());
}

/// A version write carries scheduled-release lock targets, so it commits in
/// a guarded transaction; its lock timeout answers conflict (its taken id
/// is found by the read before any lock).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_guarded_version_write_lock_timeout_answers_conflict(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release("t-r1", create("r1")).await.unwrap();
    let version = r#"[{"create":{"_id":"versions.r1.d1","_type":"post"}}]"#;
    let holder = hold_dataset_lock(&connect, lake.ds.id).await;
    let fresh = lake.mutate("t-v", version).await;
    assert!(matches!(fresh, Err(CommitError::Conflict)), "{fresh:?}");
    let taken = lake.mutate("t-r1", version).await;
    assert!(
        matches!(taken, Err(CommitError::TransactionExists)),
        "{taken:?}"
    );
    drop(holder);
    lake.mutate("t-v", version).await.unwrap();
    assert!(lake.doc("versions.r1.d1").await.is_some());
}
