//! `audit.prune`: retention pruning in bounded batches, never below the
//! floor, confirmed against its cutoff, and audited itself.

use liberty_core::ManagementLimits;
use liberty_manage::instance::AuditPrune;
use liberty_manage::{Confirm, Error, Mode, Outcome, ValidationError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, applied, operator, refused};

/// Adds `rows` audit rows dated `age_days` days ago.
async fn aged_rows(lake: &Lake, rows: i32, age_days: i32) {
    sqlx::query(
        "INSERT INTO audit_events (at, actor_kind, actor_id, front_end, command, target, outcome)
         SELECT now() - make_interval(days => $2), 'robot', 'r1', 'cli', 'cors.add',
                'project:p1', 'applied'
         FROM generate_series(1, $1)",
    )
    .bind(rows)
    .bind(age_days)
    .execute(lake.pool())
    .await
    .unwrap();
}

/// Audit rows other than the prune's own, by whether they are older than
/// `days` days.
async fn rows_older_than(lake: &Lake, days: i32) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_events
         WHERE command <> 'audit.prune' AND at < now() - make_interval(days => $1)",
    )
    .bind(days)
    .fetch_one(lake.pool())
    .await
    .unwrap()
}

fn prune(retention_days: u16) -> AuditPrune {
    AuditPrune { retention_days }
}

fn confirm() -> Confirm {
    Confirm::Typed("instance".to_owned())
}

#[sqlx::test(migrations = false)]
async fn prune_deletes_in_bounded_batches_and_keeps_recent_rows(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let batch = i32::try_from(ManagementLimits::AUDIT_PRUNE_BATCH.get()).unwrap();
    aged_rows(&lake, batch + 1, 400).await;
    aged_rows(&lake, 3, 100).await;
    let service = lake.service();
    let first = applied(&service, &operator(), prune(365), Some(&confirm()))
        .await
        .unwrap();
    assert_eq!(
        (first.pruned, first.more),
        (u64::from(ManagementLimits::AUDIT_PRUNE_BATCH.get()), true)
    );
    assert_eq!(rows_older_than(&lake, 365).await, 1, "one batch, no more");
    let second = applied(&service, &operator(), prune(365), Some(&confirm()))
        .await
        .unwrap();
    assert_eq!((second.pruned, second.more), (1, false));
    assert_eq!(second.before, first.before, "one cutoff per day");
    assert_eq!(rows_older_than(&lake, 365).await, 0);
    assert_eq!(rows_older_than(&lake, 90).await, 3, "younger rows stay");
    let log = lake.log().await;
    let audited: Vec<serde_json::Value> = log
        .committed
        .iter()
        .filter(|row| row.command == "audit.prune")
        .map(|row| serde_json::from_str(row.change.as_deref().unwrap()).unwrap())
        .collect();
    assert_eq!(audited.len(), 2, "each batch audits itself: {log:?}");
    assert_eq!(audited[1]["before"]["auditEvents"], 1, "{}", audited[1]);
}

#[sqlx::test(migrations = false)]
async fn prune_refuses_a_retention_below_the_floor(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    aged_rows(&lake, 2, 60).await;
    let service = lake.service();
    let below = ManagementLimits::MIN_AUDIT_RETENTION_DAYS - 1;
    for days in [0, 1, below] {
        let result = applied(&service, &operator(), prune(days), Some(&confirm())).await;
        refused(result, |error| {
            matches!(
                error,
                Error::Invalid(ValidationError::Field {
                    field: "retentionDays",
                    ..
                })
            )
        });
    }
    let at_floor = prune(ManagementLimits::MIN_AUDIT_RETENTION_DAYS);
    let kept = applied(&service, &operator(), at_floor, Some(&confirm()))
        .await
        .unwrap();
    assert_eq!(kept.pruned, 0, "rows younger than the floor never go");
    assert_eq!(rows_older_than(&lake, 0).await, 2);
}

#[sqlx::test(migrations = false)]
async fn prune_dry_run_counts_and_deletes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    aged_rows(&lake, 5, 400).await;
    let service = lake.service();
    let planned = service
        .run(&operator(), prune(365), Mode::DryRun, None)
        .await
        .unwrap();
    let Outcome::WouldApply(event) = planned else {
        panic!("planned: {planned:?}");
    };
    let plan = serde_json::to_value(&event).unwrap();
    assert_eq!(plan["change"]["before"]["auditEvents"], 5, "{plan}");
    assert_eq!(rows_older_than(&lake, 365).await, 5);
    let log = lake.log().await;
    assert!(
        log.committed.iter().all(|row| row.command != "audit.prune"),
        "a plan audits nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn prune_needs_its_confirmation(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    aged_rows(&lake, 1, 400).await;
    let service = lake.service();
    let unconfirmed = applied(&service, &operator(), prune(365), None).await;
    refused(unconfirmed, |error| {
        matches!(error, Error::ConfirmationRequired(_))
    });
    let wrong = Confirm::Typed("p1".to_owned());
    let mistyped = applied(&service, &operator(), prune(365), Some(&wrong)).await;
    refused(mistyped, |error| {
        matches!(error, Error::ConfirmationRequired(_))
    });
    assert_eq!(rows_older_than(&lake, 365).await, 1);
}

#[sqlx::test(migrations = false)]
async fn prune_refuses_a_stale_answer(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    aged_rows(&lake, 1, 400).await;
    let service = lake.service();
    let Err(Error::ConfirmationRequired(question)) = service
        .run(&operator(), prune(365), Mode::Apply, None)
        .await
    else {
        panic!("asked");
    };
    // Answered for a longer retention: another cutoff.
    let answer = Confirm::Answered(question.answered());
    let stale = applied(&service, &operator(), prune(400), Some(&answer)).await;
    refused(stale, |error| {
        matches!(error, Error::ConfirmationStale { .. })
    });
    applied(&service, &operator(), prune(365), Some(&answer))
        .await
        .unwrap();
    assert_eq!(rows_older_than(&lake, 365).await, 0);
}

#[sqlx::test(migrations = false)]
async fn the_server_prunes_as_the_instance_itself(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect, &[]).await;
    let batch = i32::try_from(ManagementLimits::AUDIT_PRUNE_BATCH.get()).unwrap();
    aged_rows(&lake, batch + 1, 400).await;
    aged_rows(&lake, 3, 100).await;
    let service = lake.service();
    let first = service.prune_audit_batch(prune(365)).await.unwrap();
    assert_eq!(
        (first.pruned, first.more),
        (u64::from(ManagementLimits::AUDIT_PRUNE_BATCH.get()), true)
    );
    let second = service.prune_audit_batch(prune(365)).await.unwrap();
    assert_eq!(
        (second.pruned, second.more, &second.before),
        (1, false, &first.before)
    );
    let idle = service.prune_audit_batch(prune(365)).await.unwrap();
    assert_eq!((idle.pruned, idle.more), (0, false));
    assert_eq!(rows_older_than(&lake, 365).await, 0);
    assert_eq!(rows_older_than(&lake, 90).await, 3, "younger rows stay");

    let log = lake.log().await;
    let audited: Vec<_> = log
        .committed
        .iter()
        .filter(|row| row.command == "audit.prune")
        .collect();
    assert_eq!(
        audited.len(),
        2,
        "a batch that deleted rows is audited: {log:?}"
    );
    for row in audited {
        assert_eq!(
            (
                row.actor_kind.as_str(),
                row.actor_id.as_str(),
                row.front_end.as_str()
            ),
            ("system", "audit-prune", "worker")
        );
    }
    let below = prune(ManagementLimits::MIN_AUDIT_RETENTION_DAYS - 1);
    let refused = service.prune_audit_batch(below).await;
    assert!(
        matches!(
            refused,
            Err(Error::Invalid(ValidationError::Field {
                field: "retentionDays",
                ..
            }))
        ),
        "{refused:?}"
    );
}
