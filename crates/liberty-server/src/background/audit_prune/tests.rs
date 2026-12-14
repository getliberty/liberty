//! The audit prune worker over a real store: its first pass deletes the
//! rows past the retention and logs how many, audited as the instance
//! itself; then it waits a day, so rows that age meanwhile stay until the
//! next daily pass.

use std::sync::Arc;

use liberty_core::Limits;
use liberty_manage::Service;
use liberty_store::Store;
use liberty_testkit::TraceCapture;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing_subscriber::layer::SubscriberExt as _;

use super::{AuditPruneWiring, AuditPruneWorker};
use crate::background::{PeriodicTask as _, TickOutcome};

/// Adds `rows` audit rows dated 400 days ago.
async fn aged_rows(pool: &PgPool, rows: i32) {
    sqlx::query(
        "INSERT INTO audit_events (at, actor_kind, actor_id, front_end, command, target, outcome)
         SELECT now() - make_interval(days => 400), 'robot', 'r1', 'cli', 'cors.add',
                'project:p1', 'applied'
         FROM generate_series(1, $1)",
    )
    .bind(rows)
    .execute(pool)
    .await
    .unwrap();
}

/// Audit rows other than the prune's own, by `(actor kind, actor id)`.
async fn rows(pool: &PgPool) -> Vec<(String, String, i64)> {
    sqlx::query_as(
        "SELECT actor_kind, actor_id, count(*) FROM audit_events
         GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_pass_prunes_past_the_retention_then_waits_a_day(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool.connect_lazy_with(connect);
    let store = Store::from_pool(raw.clone(), liberty_store::StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    aged_rows(&raw, 3).await;
    let service = Service::for_store(&store, Limits::DEFAULT.management).unwrap();
    let mut worker = AuditPruneWorker::from_wiring(AuditPruneWiring {
        service: Arc::new(service),
        retention_days: 365,
    });

    let capture = TraceCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    assert_eq!(worker.tick().await.unwrap(), TickOutcome::Idle);
    assert_eq!(
        rows(&raw).await,
        [("system".to_owned(), "audit-prune".to_owned(), 1)],
        "the old rows went; the prune audited itself"
    );
    let events = capture.events();
    let logged = events
        .iter()
        .find(|event| event.fields.contains_key("pruned"))
        .unwrap();
    assert_eq!(logged.fields["pruned"], "3");

    aged_rows(&raw, 2).await;
    assert_eq!(worker.tick().await.unwrap(), TickOutcome::Idle);
    assert!(
        rows(&raw)
            .await
            .contains(&("robot".to_owned(), "r1".to_owned(), 2)),
        "no second pass on the same day"
    );
}
