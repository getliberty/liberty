//! Multi-node claim exclusivity (`FOR UPDATE SKIP LOCKED`) and crash-recovery
//! (`claim_ttl`) scheduler tests.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use liberty_core::{ReleaseLimits, Timestamp};
use liberty_mutate::ReleaseAction;
use liberty_store::{
    AllowAllScheduledPublish, DocumentEventKind, EventsRequest, PublishCause, ReadAccess,
    ReleaseSchedulerReport, run_release_scheduler_once,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;
use tokio::sync::Barrier;

use super::super::fixture::ReleaseLake;
use crate::gate::Gate;

pub(super) fn ts_offset(secs: i64) -> Timestamp {
    Timestamp::try_from(OffsetDateTime::now_utc() + time::Duration::seconds(secs)).unwrap()
}

pub(super) async fn schedule_count(lake: &ReleaseLake, release_id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.release_schedules WHERE dataset_id = $1 AND release_id = $2",
    )
    .bind(lake.ds.id)
    .bind(release_id)
    .fetch_one(&lake.db)
    .await
    .unwrap()
}

pub(super) async fn scheduled_lake(pool: PgPoolOptions, connect: &PgConnectOptions) -> ReleaseLake {
    let lake = ReleaseLake::new(pool, connect).await;
    lake.release_as(
        "t-create",
        "alice",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-v1",
        r#"[{"create":{"_id":"versions.r1.doc1","_type":"post","title":"scheduled-v1"}}]"#,
    )
    .await
    .unwrap();
    let publish_at = ts_offset(60);
    lake.release_as(
        "t-schedule",
        "alice",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at,
        }],
    )
    .await
    .unwrap();
    assert_eq!(schedule_count(&lake, "r1").await, 1);

    lake
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn two_schedulers_publish_once(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Arc::new(scheduled_lake(pool, &connect).await);
    let due_now = ts_offset(120);
    let barrier = Arc::new(Barrier::new(2));
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let store = lake.store.clone();
        let b = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            b.wait().await;
            run_release_scheduler_once(
                &store,
                ReleaseLimits::DEFAULT,
                &AllowAllScheduledPublish,
                due_now,
            )
            .await
            .unwrap()
        }));
    }
    let r1 = tasks.pop().unwrap().await.unwrap();
    let r2 = tasks.pop().unwrap().await.unwrap();
    assert_eq!(r1.claimed + r2.claimed, 1, "only one scheduler may claim");
    assert_eq!(
        r1.published + r2.published,
        1,
        "only one scheduler may publish"
    );
    assert_eq!(schedule_count(&lake, "r1").await, 0);
    assert_eq!(
        lake.doc("doc1")
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("scheduled-v1")
    );
    assert!(lake.doc("versions.r1.doc1").await.is_none());
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("published")
    );

    // History events derive publishCause = release.schedule with author = scheduled_by.
    lake.wait_sequenced().await;
    let events = lake
        .store
        .document_events(
            &lake.ds,
            ReadAccess::All,
            &EventsRequest {
                id: "doc1".parse().unwrap(),
                limit: NonZeroUsize::new(10).unwrap(),
                before: None,
            },
        )
        .await
        .unwrap();
    let pub_event = events
        .events
        .iter()
        .find(|e| matches!(e.kind, DocumentEventKind::Publish { .. }))
        .expect("publish event must exist");
    assert_eq!(pub_event.author.as_deref(), Some("alice"));
    assert!(matches!(
        pub_event.kind,
        DocumentEventKind::Publish {
            cause: PublishCause::ReleaseSchedule,
            ..
        }
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn scheduler_crash_after_claim_retries(pool: PgPoolOptions, connect: PgConnectOptions) {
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
        r#"[{"create":{"_id":"versions.r1.doc1","_type":"post","title":"recovered"}}]"#,
    )
    .await
    .unwrap();
    let publish_at = ts_offset(60);
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at,
        }],
    )
    .await
    .unwrap();

    // Simulate a crashed node: claimed the row with claim_ttl=30s and died before commit.
    let claim_time = ts_offset(90);
    let claimed_until = claim_time.to_offset_date_time() + time::Duration::seconds(30);
    sqlx::query(
        "UPDATE public.release_schedules
            SET claimed_until = $1, attempts = 1
          WHERE dataset_id = $2 AND release_id = 'r1'",
    )
    .bind(claimed_until)
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();

    let limits = ReleaseLimits {
        claim_ttl: Duration::from_secs(30),
        ..ReleaseLimits::DEFAULT
    };

    // Before claimed_until expires: a healthy node must NOT steal the lease.
    let before_expiry = Timestamp::try_from(claimed_until - time::Duration::seconds(5)).unwrap();
    let report = run_release_scheduler_once(
        &lake.store,
        limits,
        &AllowAllScheduledPublish,
        before_expiry,
    )
    .await
    .unwrap();
    assert_eq!(report.claimed, 0);
    assert!(lake.doc("doc1").await.is_none());

    // After claimed_until expires: the healthy node claims and publishes.
    let after_expiry = Timestamp::try_from(claimed_until + time::Duration::seconds(1)).unwrap();
    let report =
        run_release_scheduler_once(&lake.store, limits, &AllowAllScheduledPublish, after_expiry)
            .await
            .unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.published, 1);
    assert_eq!(schedule_count(&lake, "r1").await, 0);
    assert_eq!(
        lake.doc("doc1")
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("recovered")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_waits_for_a_scheduled_publish_in_commit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = scheduled_lake(pool, &connect).await;
    let gate = Gate::hold(&connect, &lake.db, "txn_pending").await;
    tokio::join!(publish_one_due_release(&lake), lake.purge_behind(gate));
    assert_eq!(schedule_count(&lake, "r1").await, 0);
    assert!(lake.doc("doc1").await.is_none());
}

pub(super) async fn publish_one_due_release(lake: &ReleaseLake) {
    let report = run_release_scheduler_once(
        &lake.store,
        ReleaseLimits::DEFAULT,
        &AllowAllScheduledPublish,
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!(
        report,
        ReleaseSchedulerReport {
            claimed: 1,
            published: 1,
            ..ReleaseSchedulerReport::default()
        }
    );
}
