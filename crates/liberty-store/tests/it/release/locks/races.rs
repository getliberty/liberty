//! Concurrency & deterministic TOCTOU tests verifying that `release.schedule`
//! and concurrent version writes or strong-ref published deletes serialize
//! atomically inside the commit transaction (M5-R2 Senior Audit Important #1).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use liberty_core::Timestamp;
use liberty_mutate::ReleaseAction;
use liberty_store::{CommitError, InvalidWrite, LockClass};
use liberty_value::Value;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::Duration;
use tokio::sync::Barrier;

use super::super::fixture::ReleaseLake;
use crate::gate::Gate;

fn future_timestamp() -> Timestamp {
    Timestamp::try_from(time::OffsetDateTime::now_utc() + Duration::hours(1)).unwrap()
}

/// Deterministically forces the exact prepare-to-commit TOCTOU window:
/// a concurrent transaction holds Tier 2b `(ReleaseSchedule, ds)` exclusive while inserting
/// `release_schedules(r1)` (uncommitted). `delete(author-1)` passes `prepare`
/// (seeing no schedule row yet), blocks on Tier 2b shared inside
/// `write_guarded`, wakes after the schedule commits, and MUST reject with
/// `ReferencedByScheduledRelease` via the in-transaction re-check.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn delete_prepared_before_schedule_commit_is_blocked_in_tx(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(ReleaseLake::new(pool, &connect).await);
    seed_author_and_version(&lake, "r1", "author-1").await;

    // Hold Tier 2b exclusive `(ReleaseSchedule, ds)` and insert an uncommitted schedule row.
    let mut blocker = lake.db.acquire().await.unwrap();
    let mut tx = blocker.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(LockClass::ReleaseSchedule.id())
        .bind(lake.ds.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.release_schedules
            (dataset_id, release_id, publish_at, scheduled_by, release_rev)
         VALUES ($1, 'r1', now() + interval '1 hour', 'u1', 'rev-sched')",
    )
    .bind(lake.ds.id)
    .execute(&mut *tx)
    .await
    .unwrap();

    // Start delete while schedule is uncommitted: passes `prepare`, blocks on Tier 2b.
    let del_lake = Arc::clone(&lake);
    let del_task = tokio::spawn(async move {
        del_lake
            .mutate("t-del-toctou", r#"[{"delete":{"id":"author-1"}}]"#)
            .await
    });
    tokio::time::sleep(StdDuration::from_millis(80)).await;
    assert!(!del_task.is_finished(), "delete must wait on Tier 2b lock");

    // Commit schedule: delete wakes, re-checks inside its commit tx, and rejects!
    tx.commit().await.unwrap();
    let err = del_task.await.unwrap().unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { .. })
        ),
        "in-tx re-check must block delete after schedule commits, got {err:?}"
    );
    assert!(
        lake.doc("author-1").await.is_some(),
        "author-1 must survive"
    );
}

/// Deterministically forces the version-write prepare-to-commit TOCTOU window:
/// a concurrent transaction holds Tier 3 exclusive on `_.releases.r1` while
/// inserting `release_schedules(r1)` (uncommitted). `patch(versions.r1.doc)`
/// passes `prepare`, blocks on Tier 3 shared lock of `_.releases.r1` inside
/// `write_guarded`, wakes after schedule commits, and MUST reject with
/// `ScheduledReleaseVersion`.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn version_write_prepared_before_schedule_commit_is_blocked_in_tx(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(ReleaseLake::new(pool, &connect).await);
    seed_version(&lake, "r1", 0).await;

    let mut blocker = lake.db.acquire().await.unwrap();
    let mut tx = blocker.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(liberty_write.family_lock_key($1, '_.releases.r1'))")
        .bind(lake.ds.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.release_schedules
            (dataset_id, release_id, publish_at, scheduled_by, release_rev)
         VALUES ($1, 'r1', now() + interval '1 hour', 'u1', 'rev-sched')",
    )
    .bind(lake.ds.id)
    .execute(&mut *tx)
    .await
    .unwrap();

    let patch_lake = Arc::clone(&lake);
    let patch_task = tokio::spawn(async move {
        patch_lake
            .mutate(
                "t-ver-toctou",
                r#"[{"patch":{"id":"versions.r1.doc","set":{"title":"raced"}}}]"#,
            )
            .await
    });
    tokio::time::sleep(StdDuration::from_millis(80)).await;
    assert!(
        !patch_task.is_finished(),
        "patch must wait on Tier 3 _.releases.r1 lock"
    );

    tx.commit().await.unwrap();
    let err = patch_task.await.unwrap().unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { .. })
        ),
        "in-tx re-check must block version write after schedule commits, got {err:?}"
    );
    let doc = lake.doc("versions.r1.doc").await.unwrap();
    assert_eq!(doc.get("title").and_then(Value::as_str), Some("v0"));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_schedule_and_version_write_serialize_atomically(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(ReleaseLake::new(pool, &connect).await);
    for round in 0..6 {
        let rel = format!("rv{round}");
        seed_version(&lake, &rel, round).await;
        let barrier = Arc::new(Barrier::new(2));
        let (l1, b1, r1) = (Arc::clone(&lake), Arc::clone(&barrier), rel.clone());
        let sched = tokio::spawn(async move {
            b1.wait().await;
            l1.release(
                &format!("t-sc-{round}"),
                vec![ReleaseAction::Schedule {
                    release: r1.parse().unwrap(),
                    publish_at: future_timestamp(),
                }],
            )
            .await
        });
        let (l2, b2, r2) = (Arc::clone(&lake), Arc::clone(&barrier), rel.clone());
        let patch = tokio::spawn(async move {
            b2.wait().await;
            l2.mutate(
                &format!("t-pt-{round}"),
                &format!(r#"[{{"patch":{{"id":"versions.{r2}.doc","set":{{"title":"v1"}}}}}}]"#),
            )
            .await
        });
        let (sched_res, patch_res) = tokio::join!(sched, patch);
        assert!(sched_res.unwrap().is_ok());
        let title = lake
            .doc(&format!("versions.{rel}.doc"))
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match patch_res.unwrap() {
            Ok(_) => assert_eq!(title.as_deref(), Some("v1")),
            Err(CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { .. })) => {
                assert_eq!(title.as_deref(), Some("v0"));
            }
            Err(other) => panic!("unexpected error on round {round}: {other:?}"),
        }
    }
}

async fn seed_author_and_version(lake: &ReleaseLake, rel: &str, author: &str) {
    lake.mutate(
        "t-a",
        &format!(r#"[{{"create":{{"_id":"{author}","_type":"author","name":"Ada"}}}}]"#),
    )
    .await
    .unwrap();
    lake.release(
        "t-c",
        vec![ReleaseAction::Create {
            release: rel.parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-v",
        &format!(
            r#"[{{"create":{{"_id":"versions.{rel}.post","_type":"post","author":{{"_type":"reference","_ref":"{author}"}}}}}}]"#
        ),
    )
    .await
    .unwrap();
}

async fn seed_version(lake: &ReleaseLake, rel: &str, round: usize) {
    lake.release(
        &format!("t-c-{round}"),
        vec![ReleaseAction::Create {
            release: rel.parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        &format!("t-v-{round}"),
        &format!(r#"[{{"create":{{"_id":"versions.{rel}.doc","_type":"post","title":"v0"}}}}]"#),
    )
    .await
    .unwrap();
}

/// A schedule that passed its live check holds Tier 1 shared. The purge
/// must let the foreign key check finish before it can take Tier 1 exclusive.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_allows_schedule_foreign_key_check(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = ReleaseLake::new(pool, &connect).await;
    seed_version(&lake, "r1", 0).await;
    let gate = Gate::hold(&connect, &lake.db, "public.release_schedules").await;
    let schedule = lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: future_timestamp(),
        }],
    );
    let (scheduled, ()) = tokio::join!(schedule, lake.purge_behind(gate));
    scheduled.expect("the schedule lost its live dataset lock");
}
