//! Multi-action release batch tests targeting the same `ReleaseId` in one
//! commit (M5-R2 Senior Audit Important #4).

use liberty_core::Timestamp;
use liberty_mutate::{ReleaseAction, ReleaseError};
use liberty_store::CommitError;
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::Duration;

use super::super::fixture::ReleaseLake;

fn future_timestamp() -> Timestamp {
    Timestamp::try_from(time::OffsetDateTime::now_utc() + Duration::hours(1)).unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn duplicate_create_same_release_in_one_batch_returns_already_exists(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    let err = lake
        .release(
            "t-dup-create",
            vec![
                ReleaseAction::Create {
                    release: "r1".parse().unwrap(),
                    metadata: None,
                },
                ReleaseAction::Create {
                    release: "r1".parse().unwrap(),
                    metadata: None,
                },
            ],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Release { index: 1, ref kind }
                if matches!(kind.as_ref(), ReleaseError::AlreadyExists { .. })
        ),
        "expected AlreadyExists at action index 1, got {err:?}"
    );
    assert!(lake.doc("_.releases.r1").await.is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn create_then_schedule_and_schedule_then_unschedule_in_one_batch(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = ReleaseLake::new(pool, &connect).await;
    let publish_at = future_timestamp();

    // `[Create(r1), Schedule(r1)]` succeeds atomically with matching `release_rev`.
    lake.release(
        "t-create-and-sched",
        vec![
            ReleaseAction::Create {
                release: "r1".parse().unwrap(),
                metadata: None,
            },
            ReleaseAction::Schedule {
                release: "r1".parse().unwrap(),
                publish_at,
            },
        ],
    )
    .await
    .unwrap();
    let rel = lake.doc("_.releases.r1").await.unwrap();
    assert_eq!(rel.get("state").and_then(Value::as_str), Some("scheduled"));
    let doc_rev = rel.get("_rev").and_then(Value::as_str).unwrap();
    let sched_rev: String = sqlx::query_scalar(
        "SELECT release_rev FROM public.release_schedules WHERE dataset_id = $1 AND release_id = 'r1'",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(sched_rev, doc_rev);

    // `[Create(r2), Schedule(r2), Unschedule(r2)]` collapses schedule ops to active + no schedule row.
    lake.release(
        "t-sched-unsched",
        vec![
            ReleaseAction::Create {
                release: "r2".parse().unwrap(),
                metadata: None,
            },
            ReleaseAction::Schedule {
                release: "r2".parse().unwrap(),
                publish_at,
            },
            ReleaseAction::Unschedule {
                release: "r2".parse().unwrap(),
                if_revision: None,
            },
        ],
    )
    .await
    .unwrap();
    let rel2 = lake.doc("_.releases.r2").await.unwrap();
    assert_eq!(rel2.get("state").and_then(Value::as_str), Some("active"));
    let sched_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM public.release_schedules
             WHERE dataset_id = $1 AND release_id = 'r2'
        )",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert!(
        !sched_exists,
        "schedule + unschedule in one batch must leave no schedule row"
    );
}
