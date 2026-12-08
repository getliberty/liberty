//! Scheduled publish failure recording, unscheduling, and `release_rev`
//! consistency tests.

use liberty_core::ReleaseLimits;
use liberty_mutate::ReleaseAction;
use liberty_store::{AllowAllScheduledPublish, run_release_scheduler_once};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use super::claims::{schedule_count, ts_offset};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn failed_scheduled_publish_sets_release_error(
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
    // Version with non-object `_system` makes publish fail deterministically.
    lake.mutate(
        "t-v1",
        r#"[{"create":{"_id":"versions.r1.bad","_type":"post","_system":"broken"}}]"#,
    )
    .await
    .unwrap();
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(60),
        }],
    )
    .await
    .unwrap();

    let limits = ReleaseLimits {
        max_attempts: 2,
        ..ReleaseLimits::DEFAULT
    };
    let report = run_release_scheduler_once(
        &lake.store,
        limits,
        &AllowAllScheduledPublish,
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!(report.claimed, 1);
    assert_eq!(report.published, 0);
    assert_eq!(report.failed, 1);

    let rel = lake.doc("_.releases.r1").await.unwrap();
    let msg = rel
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .expect("failed release must record error.message");
    assert!(!msg.is_empty(), "error.message must be non-empty");

    // Not retried silently after terminal failure.
    let report2 = run_release_scheduler_once(
        &lake.store,
        limits,
        &AllowAllScheduledPublish,
        ts_offset(600),
    )
    .await
    .unwrap();
    assert_eq!(report2.claimed, 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unschedule_removes_job(pool: PgPoolOptions, connect: PgConnectOptions) {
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
        r#"[{"create":{"_id":"versions.r1.doc1","_type":"post","title":"draft"}}]"#,
    )
    .await
    .unwrap();
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(60),
        }],
    )
    .await
    .unwrap();
    assert_eq!(schedule_count(&lake, "r1").await, 1);

    lake.release(
        "t-unschedule",
        vec![ReleaseAction::Unschedule {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    assert_eq!(schedule_count(&lake, "r1").await, 0);
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("active")
    );

    let report = run_release_scheduler_once(
        &lake.store,
        ReleaseLimits::DEFAULT,
        &AllowAllScheduledPublish,
        ts_offset(120),
    )
    .await
    .unwrap();
    assert_eq!(report.claimed, 0);
    assert!(lake.doc("doc1").await.is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn schedule_row_release_rev_matches_release_document_rev(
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
    lake.release(
        "t-sched-1",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(300),
        }],
    )
    .await
    .unwrap();

    let doc_rev: String = sqlx::query_scalar(
        "SELECT rev FROM public.documents WHERE dataset_id = $1 AND id = '_.releases.r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    let sched_rev: String = sqlx::query_scalar(
        "SELECT release_rev FROM public.release_schedules WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(sched_rev, doc_rev);
    assert_eq!(
        lake.doc("_.releases.r1")
            .await
            .unwrap()
            .get("_rev")
            .and_then(Value::as_str),
        Some(sched_rev.as_str())
    );

    // Unschedule and re-schedule: release_rev must update to the new _rev.
    lake.release(
        "t-unsched",
        vec![ReleaseAction::Unschedule {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    lake.release(
        "t-sched-2",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: ts_offset(600),
        }],
    )
    .await
    .unwrap();
    let doc_rev2: String = sqlx::query_scalar(
        "SELECT rev FROM public.documents WHERE dataset_id = $1 AND id = '_.releases.r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    let sched_rev2: String = sqlx::query_scalar(
        "SELECT release_rev FROM public.release_schedules WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_ne!(doc_rev, doc_rev2);
    assert_eq!(sched_rev2, doc_rev2);
}
