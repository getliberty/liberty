//! Database pool occupancy gauges (`Store::pool_stats`) and acquire wait /
//! timeout recording (`DbConnectionWaitTime`, `DbConnectionTimeouts`).

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use liberty_api::telemetry::{AttributeValue, pool_observer};
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_core::{DatasetScope, DocumentId, EvaluationMemory, Perspective, Timestamp};
use liberty_store::{
    ExportRequest, HistoryPoint, PRIMARY_POOL_NAME, PoolStats, ReadAccess, Store, StoreError,
    StoreOptions,
};
use liberty_testkit::{CapturingRecorder, Instrument};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::store_over;

const DOCS: [&str; 1] = [r#"{"_id":"a","_type":"t"}"#];

fn d1_scope() -> DatasetScope {
    DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    }
}

async fn wait_for_stats(store: &Store, check: impl Fn(PoolStats) -> bool) -> PoolStats {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let stats = store.pool_stats();
            if check(stats) {
                return stats;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("pool_stats never satisfied check: {:?}", store.pool_stats()))
}

/// `store.pool_stats()` tracks `used`, `idle`, `max` and `pending` across
/// concurrent checkouts, dropped/cancelled acquire futures and connection
/// returns.
#[sqlx::test]
async fn pool_gauges_follow_checkouts(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw_pool = pool
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(connect);
    let store = store_over(raw_pool, &StoreOptions::TEST, &DOCS).await;
    let initial = wait_for_stats(&store, |s| s.used == 0 && s.pending == 0).await;
    assert_eq!(initial.max, 1);

    let scope = d1_scope();
    let held_source = store
        .open_source(&scope, &Perspective::Raw, EvaluationMemory::DEFAULT, |_| {
            ReadAccess::All
        })
        .await
        .unwrap();
    let during_checkout = store.pool_stats();
    assert_eq!(during_checkout.used, 1);
    assert_eq!(during_checkout.idle, 0);
    assert_eq!(during_checkout.max, 1);
    assert_eq!(during_checkout.pending, 0);

    // Spawn a second acquire that blocks on the exhausted pool, verify
    // `pending == 1`, then cancel/abort it and verify `pending` returns to 0.
    let waiting_store = store.clone();
    let waiter = tokio::spawn(async move { waiting_store.dataset(&d1_scope()).await });
    let while_waiting = wait_for_stats(&store, |s| s.pending == 1).await;
    assert_eq!(while_waiting.used, 1);

    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let after_cancel = wait_for_stats(&store, |s| s.pending == 0).await;
    assert_eq!(after_cancel.used, 1);

    drop(held_source);
    let after_drop = wait_for_stats(&store, |s| s.used == 0 && s.idle == 1).await;
    assert_eq!(after_drop.max, 1);
    assert_eq!(after_drop.pending, 0);
}

async fn single_conn_recorded_store(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) -> (Store, Arc<CapturingRecorder>) {
    // Seed with a normal timeout so heavy parallel test load never trips the
    // short acquire timeout below before the test begins.
    let _seed = store_over(
        pool.clone().connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        &DOCS,
    )
    .await;
    let raw_pool = pool
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy_with(connect);
    let recorder = Arc::new(CapturingRecorder::default());
    let store = Store::from_pool(raw_pool, StoreOptions::TEST)
        .unwrap()
        .with_pool_observer(pool_observer(recorder.clone()));
    (store, recorder)
}

fn assert_overloaded(err: &StoreError) {
    assert!(matches!(err, StoreError::Overloaded(_)), "{err:?}");
}

/// `DbConnectionWaitTime` is recorded on pool acquire and
/// `DbConnectionTimeouts` on pool timeout, both carrying
/// `db.client.connection.pool.name = "primary"`.
#[sqlx::test]
async fn pool_wait_and_timeouts_recorded(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, recorder) = single_conn_recorded_store(pool, connect).await;

    let scope = d1_scope();
    let _ds = store.dataset(&scope).await.unwrap();
    let waits = recorder.of(Instrument::Histogram(Histogram::DbConnectionWaitTime));
    assert_eq!(waits.len(), 1);
    assert!(waits[0].value >= 0.0);
    assert_eq!(
        waits[0].get(AttributeKey::DbClientConnectionPoolName),
        Some(AttributeValue::Static(PRIMARY_POOL_NAME))
    );
    assert_eq!(
        recorder.of(Instrument::Counter(Counter::DbConnectionTimeouts)),
        []
    );

    // Hold the single connection via `open_source` and trigger an acquire timeout.
    let held_source = store
        .open_source(&scope, &Perspective::Raw, EvaluationMemory::DEFAULT, |_| {
            ReadAccess::All
        })
        .await
        .unwrap();
    assert_overloaded(&store.dataset(&scope).await.unwrap_err());
    let timeouts = recorder.of(Instrument::Counter(Counter::DbConnectionTimeouts));
    assert_eq!(timeouts.len(), 1);
    assert_eq!(timeouts[0].value, 1.0);
    assert_eq!(
        timeouts[0].get(AttributeKey::DbClientConnectionPoolName),
        Some(AttributeValue::Static(PRIMARY_POOL_NAME))
    );
    assert_eq!(store.pool_stats().pending, 0);
    drop(held_source);
}

fn export_req() -> ExportRequest {
    ExportRequest {
        types: None,
        after_id: None,
        page_size: NonZeroUsize::new(10).unwrap(),
        min_rate: liberty_core::HttpLimits::DEFAULT.result_rate(),
        max_snapshot: liberty_core::RequestLimits::DEFAULT.export_max_snapshot,
    }
}

async fn exercise_primary_callers_ok(
    store: &Store,
    scope: &DatasetScope,
    ds: &liberty_store::DatasetHandle,
    doc_id: &DocumentId,
    now: Timestamp,
) {
    assert!(
        store
            .access()
            .find_principal_by_token_digest(&[0_u8; 32], now)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .catalog()
            .datasets(&scope.project)
            .await
            .unwrap()
            .len(),
        1
    );
    let _page = store
        .export_documents(ds, |_| ReadAccess::All, export_req())
        .next_page()
        .await
        .unwrap();
    let _hist = store
        .documents_at(
            ds,
            ReadAccess::All,
            std::slice::from_ref(doc_id),
            &HistoryPoint::LastRevision,
        )
        .await
        .unwrap();
}

async fn assert_primary_callers_timeout(
    store: &Store,
    scope: &DatasetScope,
    ds: &liberty_store::DatasetHandle,
    doc_id: &DocumentId,
    now: Timestamp,
) {
    assert_overloaded(
        &store
            .access()
            .find_principal_by_token_digest(&[0_u8; 32], now)
            .await
            .unwrap_err(),
    );
    assert_overloaded(&store.catalog().datasets(&scope.project).await.unwrap_err());
    assert_overloaded(
        &store
            .export_documents(ds, |_| ReadAccess::All, export_req())
            .next_page()
            .await
            .unwrap_err(),
    );
    assert_overloaded(
        &store
            .documents_at(
                ds,
                ReadAccess::All,
                std::slice::from_ref(doc_id),
                &HistoryPoint::LastRevision,
            )
            .await
            .unwrap_err(),
    );
}

/// Every primary-pool caller (`AccessCatalog`, `Catalog`, `ExportPages`,
/// `History`) routes through `TrackedPool` and records both
/// `DbConnectionWaitTime` on acquire and `DbConnectionTimeouts` on
/// `PoolTimedOut`.
#[sqlx::test]
async fn primary_pool_callers_record_wait_and_timeouts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, recorder) = single_conn_recorded_store(pool, connect).await;

    let scope = d1_scope();
    let ds = store.dataset(&scope).await.unwrap();
    let now: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let doc_id: DocumentId = "a".parse().unwrap();

    let before_waits = recorder
        .of(Instrument::Histogram(Histogram::DbConnectionWaitTime))
        .len();
    exercise_primary_callers_ok(&store, &scope, &ds, &doc_id, now).await;
    let after_waits = recorder
        .of(Instrument::Histogram(Histogram::DbConnectionWaitTime))
        .len();
    assert!(
        after_waits >= before_waits + 4,
        "expected >= 4 wait_time observations across access/catalog/export/history, got {}",
        after_waits - before_waits
    );
    assert_eq!(
        recorder.of(Instrument::Counter(Counter::DbConnectionTimeouts)),
        []
    );

    let held_source = store
        .open_source(&scope, &Perspective::Raw, EvaluationMemory::DEFAULT, |_| {
            ReadAccess::All
        })
        .await
        .unwrap();
    assert_primary_callers_timeout(&store, &scope, &ds, &doc_id, now).await;

    let timeouts = recorder.of(Instrument::Counter(Counter::DbConnectionTimeouts));
    assert_eq!(timeouts.len(), 4);
    for rec in timeouts {
        assert_eq!(rec.value, 1.0);
        assert_eq!(
            rec.get(AttributeKey::DbClientConnectionPoolName),
            Some(AttributeValue::Static(PRIMARY_POOL_NAME))
        );
    }
    assert_eq!(store.pool_stats().pending, 0);
    drop(held_source);
}
