//! Runtime grant re-check tests for scheduled publish: immediate terminal
//! failure on `Denied` (M5 plan Q9) vs retry-until-`max_attempts` on transient
//! authorizer errors.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use liberty_core::{ReleaseId, ReleaseLimits};
use liberty_mutate::ReleaseAction;
use liberty_store::{
    AllowAllScheduledPublish, DatasetHandle, PublishAuthorization, ReleaseSchedulerReport,
    ScheduledPublishAuthorizer, StoreError, run_release_scheduler_once,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use super::claims::{publish_one_due_release, schedule_count, scheduled_lake, ts_offset};

struct DenyUserAuthorizer {
    denied_user: String,
    reason: String,
}

impl ScheduledPublishAuthorizer for DenyUserAuthorizer {
    fn authorize<'a>(
        &'a self,
        _dataset: &'a DatasetHandle,
        _release: &'a ReleaseId,
        scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        let decision = if scheduled_by == self.denied_user {
            PublishAuthorization::Denied {
                reason: self.reason.clone(),
            }
        } else {
            PublishAuthorization::Allowed(liberty_store::WriteGrants::allow_all())
        };
        Box::pin(std::future::ready(Ok(decision)))
    }
}

struct TransientErrorAuthorizer;

impl ScheduledPublishAuthorizer for TransientErrorAuthorizer {
    fn authorize<'a>(
        &'a self,
        _dataset: &'a DatasetHandle,
        _release: &'a ReleaseId,
        _scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        Box::pin(std::future::ready(Err(StoreError::Invariant(
            "simulated transient grant lookup outage",
        ))))
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn scheduled_publish_rechecks_grants_at_run_time(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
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
        "t-v1",
        r#"[{"create":{"_id":"versions.r1.doc1","_type":"post","title":"secret"}}]"#,
    )
    .await
    .unwrap();
    lake.release_as(
        "t-schedule",
        "bob",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(60),
        }],
    )
    .await
    .unwrap();

    // At publish time, bob's write grants have been revoked.
    let authz = DenyUserAuthorizer {
        denied_user: "bob".to_owned(),
        reason: "user bob no longer has publish permissions".to_owned(),
    };
    let report =
        run_release_scheduler_once(&lake.store, ReleaseLimits::DEFAULT, &authz, ts_offset(120))
            .await
            .unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.published, 0);
    assert_eq!(report.failed, 1);

    // Document was NOT published, release document carries error.message, and
    // grant denial parked the schedule immediately on attempt 1 (per Q9).
    assert!(lake.doc("doc1").await.is_none());
    let rel = lake.doc("_.releases.r1").await.unwrap();
    let msg = rel
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str);
    assert_eq!(msg, Some("user bob no longer has publish permissions"));
    let attempts: i32 = sqlx::query_scalar(
        "SELECT attempts FROM public.release_schedules WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(
        attempts,
        i32::try_from(ReleaseLimits::DEFAULT.max_attempts).unwrap(),
        "grant Denied must park immediately at max_attempts on first denial"
    );

    // Subsequent tick must NOT keep retrying a denied release forever.
    let report2 =
        run_release_scheduler_once(&lake.store, ReleaseLimits::DEFAULT, &authz, ts_offset(600))
            .await
            .unwrap();
    assert_eq!(report2.claimed, 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn scheduler_grant_error_retries_until_max_attempts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release_as(
        "t-create",
        "carol",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.release_as(
        "t-schedule",
        "carol",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(60),
        }],
    )
    .await
    .unwrap();

    let limits = ReleaseLimits {
        claim_ttl: Duration::from_secs(10),
        max_attempts: 2,
        ..ReleaseLimits::DEFAULT
    };
    // Attempt 1: transient authorizer Err does NOT record error.message yet.
    let r1 = run_release_scheduler_once(
        &lake.store,
        limits,
        &TransientErrorAuthorizer,
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!((r1.claimed, r1.failed), (1, 1));
    assert!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("error")
            .is_none(),
        "transient authorizer error must retry before recording terminal error"
    );

    // Attempt 2 (after claim_ttl expires): reaches max_attempts and records error.message.
    let r2 = run_release_scheduler_once(
        &lake.store,
        limits,
        &TransientErrorAuthorizer,
        ts_offset(140),
    )
    .await
    .unwrap();
    assert_eq!((r2.claimed, r2.failed), (1, 1));
    let rel = lake.doc("_.releases.r1").await.unwrap();
    assert!(
        rel.get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("simulated transient grant lookup outage")),
        "expected recorded error.message after max_attempts, got {rel:?}"
    );
    // Attempt 3: parked, not claimed again.
    let r3 = run_release_scheduler_once(
        &lake.store,
        limits,
        &TransientErrorAuthorizer,
        ts_offset(200),
    )
    .await
    .unwrap();
    assert_eq!(r3.claimed, 0);
}

/// Reuse the dataset name after authorization but before the scheduler
/// can commit the job it already claimed for the old numeric dataset ID.
struct PurgeAfterClaim<'a> {
    lake: &'a ReleaseLake,
    connect: &'a PgConnectOptions,
}

impl ScheduledPublishAuthorizer for PurgeAfterClaim<'_> {
    fn authorize<'a>(
        &'a self,
        dataset: &'a DatasetHandle,
        release: &'a ReleaseId,
        scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        Box::pin(async move {
            let grants = AllowAllScheduledPublish
                .authorize(dataset, release, scheduled_by)
                .await?;
            assert_eq!(dataset.id, self.lake.ds.id);
            let old = self.lake.doc("_.releases.r1").await.unwrap();
            self.lake.tombstone().await;
            self.lake.purge().await;
            // Deliberately reuse the release ID and revision on another node.
            // Neither stale publish nor stale cleanup may reach this schedule.
            let fresh = scheduled_lake(PgPoolOptions::new(), self.connect).await;
            assert_eq!(fresh.ds.scope, dataset.scope);
            assert_ne!(fresh.ds.id, dataset.id);
            let new = fresh.doc("_.releases.r1").await.unwrap();
            assert_eq!(
                new.get("_rev").and_then(Value::as_str).unwrap(),
                old.get("_rev").and_then(Value::as_str).unwrap()
            );
            Ok(grants)
        })
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_after_claim_prevents_publish_into_a_recreated_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = scheduled_lake(pool, &connect).await;
    let report = run_release_scheduler_once(
        &lake.store,
        ReleaseLimits::DEFAULT,
        &PurgeAfterClaim {
            lake: &lake,
            connect: &connect,
        },
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!(
        report,
        ReleaseSchedulerReport {
            claimed: 1,
            cleaned: 1,
            ..ReleaseSchedulerReport::default()
        }
    );
    let replacement = lake.store.dataset(&lake.ds.scope).await.unwrap();
    assert_ne!(replacement.id, lake.ds.id);
    assert_eq!(schedule_count(&lake, "r1").await, 0);
    assert!(lake.doc("doc1").await.is_none());
    let fresh = ReleaseLake {
        ds: replacement,
        ..lake
    };
    assert_eq!(schedule_count(&fresh, "r1").await, 1);
    assert!(fresh.doc("doc1").await.is_none());
    assert!(fresh.doc("versions.r1.doc1").await.is_some());
    publish_one_due_release(&fresh).await;
    assert!(fresh.doc("doc1").await.is_some());
    assert_eq!(schedule_count(&fresh, "r1").await, 0);
}
