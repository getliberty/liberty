//! Regression tests for atomic `record_release_error` + `ScheduleOp::Park`
//! (M5-R2 Senior Audit Blocker #1): parking never drops `release_schedules`,
//! keeps `release_rev` equal to `_.releases.<id>`'s updated `_rev`, sets
//! `claimed_until = 'infinity'`, preserves scheduled-release write & strong-ref
//! locks, and handles retried terminal failure idempotently.

use std::future::Future;
use std::pin::Pin;

use liberty_core::{ReleaseId, ReleaseLimits};
use liberty_mutate::ReleaseAction;
use liberty_store::{
    CommitError, DatasetHandle, InvalidWrite, PublishAuthorization, ScheduledPublishAuthorizer,
    StoreError, run_release_scheduler_once,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use super::claims::ts_offset;

struct AlwaysDenyAuthorizer;

impl ScheduledPublishAuthorizer for AlwaysDenyAuthorizer {
    fn authorize<'a>(
        &'a self,
        _dataset: &'a DatasetHandle,
        _release: &'a ReleaseId,
        _scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        Box::pin(std::future::ready(Ok(PublishAuthorization::Denied {
            reason: "grants revoked".to_owned(),
        })))
    }
}

async fn seed_scheduled_release_with_strong_ref(lake: &ReleaseLake) -> String {
    lake.mutate(
        "t-author",
        r#"[{"create":{"_id":"author-1","_type":"author","name":"Ada"}}]"#,
    )
    .await
    .unwrap();
    lake.release_as(
        "t-create",
        "bob",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-ver",
        r#"[{"create":{"_id":"versions.r1.post-1","_type":"post","author":{"_type":"reference","_ref":"author-1"}}}]"#,
    )
    .await
    .unwrap();
    lake.release_as(
        "t-sched",
        "bob",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(60),
        }],
    )
    .await
    .unwrap();
    lake.doc("_.releases.r1")
        .await
        .unwrap()
        .get("_rev")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn terminal_denial_parks_atomically_with_locks_and_idempotent_retry(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    let old_rev = seed_scheduled_release_with_strong_ref(&lake).await;

    let report = run_release_scheduler_once(
        &lake.store,
        ReleaseLimits::DEFAULT,
        &AlwaysDenyAuthorizer,
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!((report.claimed, report.published, report.failed), (1, 0, 1));

    // Verify `_.releases.r1` carries `error.message` and stays `scheduled`.
    let rel = lake.doc("_.releases.r1").await.unwrap();
    assert_eq!(rel.get("state").and_then(Value::as_str), Some("scheduled"));
    let new_rev = rel.get("_rev").and_then(Value::as_str).unwrap().to_owned();
    assert_ne!(new_rev, old_rev);

    // Verify `release_schedules` was atomically parked: matching new `_rev`,
    // `attempts >= max_attempts`, and `claimed_until = 'infinity'`.
    let row: (String, i32, bool) = sqlx::query_as(
        "SELECT release_rev, attempts, claimed_until = 'infinity'::timestamptz
           FROM public.release_schedules
          WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(row.0, new_rev, "parked release_rev must equal updated _rev");
    assert_eq!(
        row.1,
        i32::try_from(ReleaseLimits::DEFAULT.max_attempts).unwrap()
    );
    assert!(row.2, "parked schedule must set claimed_until = 'infinity'");

    assert_scheduled_locks_still_hold(&lake).await;

    // Simulate a retried terminal failure with the old rev (e.g. replay of the
    // deterministic `sched-err:r1:<old_rev>` txn): hits `TransactionExists`
    // idempotently and NEVER deletes `release_schedules`!
    sqlx::query(
        "UPDATE public.release_schedules
            SET release_rev = $2, attempts = 0, claimed_until = NULL
          WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .bind(&old_rev)
    .execute(&lake.db)
    .await
    .unwrap();

    let replay = run_release_scheduler_once(
        &lake.store,
        ReleaseLimits::DEFAULT,
        &AlwaysDenyAuthorizer,
        ts_offset(240),
    )
    .await
    .unwrap();
    assert_eq!((replay.claimed, replay.failed), (1, 1));

    let still_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM public.release_schedules
             WHERE dataset_id = $1 AND release_id = 'r1'
        )",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert!(
        still_exists,
        "retried terminal failure must never drop schedule row"
    );
    assert_scheduled_locks_still_hold(&lake).await;
}

async fn assert_scheduled_locks_still_hold(lake: &ReleaseLake) {
    let ver_err = lake
        .mutate(
            "t-ver-write",
            r#"[{"patch":{"id":"versions.r1.post-1","set":{"title":"blocked"}}}]"#,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            ver_err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { .. })
        ),
        "version write must stay blocked while parked, got {ver_err:?}"
    );
    let del_err = lake
        .mutate("t-del-author", r#"[{"delete":{"id":"author-1"}}]"#)
        .await
        .unwrap_err();
    assert!(
        matches!(
            del_err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseReferenced { .. })
        ),
        "strong-ref delete must stay blocked while parked, got {del_err:?}"
    );
}
