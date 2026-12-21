//! No schedule is ever stranded: a dataset whose commits are refused holds
//! up no other dataset's release and spends none of its own attempts, and
//! a schedule whose worker died on the last attempt still ends with an
//! error on its release.

use std::time::{Duration, Instant};

use liberty_core::{AclMode, DatasetScope, ReleaseLimits, Timestamp};
use liberty_mutate::ReleaseAction;
use liberty_store::{
    AllowAllScheduledPublish, ReleaseSchedulerReport, StoreError, run_release_scheduler_once,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::fixture::ReleaseLake;
use super::claims::{schedule_count, scheduled_lake, ts_offset};

/// The same store on a second dataset, with its own due release `r1`.
async fn second_scheduled(lake: &ReleaseLake) -> ReleaseLake {
    let scope = DatasetScope {
        project: lake.ds.scope.project.clone(),
        dataset: "second".parse().unwrap(),
    };
    lake.store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let second = ReleaseLake {
        store: lake.store.clone(),
        ds: lake.store.dataset(&scope).await.unwrap(),
        db: lake.db.clone(),
    };
    let release: liberty_core::ReleaseId = "r1".parse().unwrap();
    let create = ReleaseAction::Create {
        release: release.clone(),
        metadata: None,
    };
    second.release("s-create", vec![create]).await.unwrap();
    let schedule = ReleaseAction::Schedule {
        release,
        publish_at: ts_offset(90),
    };
    second.release("s-schedule", vec![schedule]).await.unwrap();
    second
}

/// Halts the dataset's sequencer (`OL900`): its commits are refused.
async fn halt(lake: &ReleaseLake) {
    for sql in [
        "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         VALUES ($1, 'x', now(), '0/2', '{a}', '{\"\"}'), ($1, 'y', now(), '0/1', '{a}', '{x}')",
        "INSERT INTO txn_pending (dataset_id, hint_lsn, txn_id)
         VALUES ($1, '0/1', 'y'), ($1, '0/2', 'x')",
    ] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .execute(&lake.db)
            .await
            .unwrap();
    }
    lake.mutate("wake", r#"[{"create":{"_id":"w","_type":"t"}}]"#)
        .await
        .unwrap();
    let start = Instant::now();
    while lake.store.halted_datasets() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "never halted");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn run(lake: &ReleaseLake, now: Timestamp) -> Result<ReleaseSchedulerReport, StoreError> {
    let authorizer = &AllowAllScheduledPublish;
    run_release_scheduler_once(&lake.store, ReleaseLimits::DEFAULT, authorizer, now).await
}

async fn attempts(lake: &ReleaseLake) -> i32 {
    sqlx::query_scalar("SELECT attempts FROM release_schedules WHERE dataset_id = $1")
        .bind(lake.ds.id)
        .fetch_one(&lake.db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_halted_dataset_strands_neither_other_releases_nor_its_own(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let halted = scheduled_lake(pool, &connect).await;
    let healthy = second_scheduled(&halted).await;
    halt(&halted).await;

    let report = run(&halted, ts_offset(120)).await.unwrap();
    assert_eq!((report.claimed, report.published), (2, 1));
    assert_eq!(schedule_count(&healthy, "r1").await, 0);

    // The halted one is tried again once its claim expires, however often.
    let ttl = i64::try_from(ReleaseLimits::DEFAULT.claim_ttl.as_secs()).unwrap();
    for pass in 1..=i64::from(ReleaseLimits::DEFAULT.max_attempts) + 1 {
        assert_eq!(attempts(&halted).await, 0, "pass {pass} spent an attempt");
        let now = ts_offset(120 + pass * (ttl + 1));
        assert_eq!(run(&halted, now).await.unwrap().claimed, 1, "pass {pass}");
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_worker_that_died_on_the_last_attempt_leaves_an_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = scheduled_lake(pool, &connect).await;
    sqlx::query(
        "UPDATE release_schedules SET attempts = $2, claimed_until = $3 WHERE dataset_id = $1",
    )
    .bind(lake.ds.id)
    .bind(i32::try_from(ReleaseLimits::DEFAULT.max_attempts).unwrap())
    .bind(ts_offset(100).to_offset_date_time())
    .execute(&lake.db)
    .await
    .unwrap();

    let report = run(&lake, ts_offset(120)).await.unwrap();
    assert_eq!((report.claimed, report.published, report.failed), (1, 0, 1));
    let release = lake.doc("_.releases.r1").await.unwrap();
    let message = release.get("error").and_then(|error| error.get("message"));
    let message = message.and_then(Value::as_str).unwrap();
    assert!(message.contains("attempts"), "{message}");

    let again = run(&lake, ts_offset(600)).await.unwrap();
    assert_eq!(again.claimed, 0, "parked once the error is recorded");
}
