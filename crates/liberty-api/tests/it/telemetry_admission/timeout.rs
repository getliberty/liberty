//! Post-acquire 504 timeout non-misattribution test (OBS-4).

use std::time::Duration;

use http::StatusCode;
use liberty_api::GateKind;
use liberty_core::HttpLimits;
use liberty_store::StoreOptions;
use liberty_testkit::TEST_LIMITS;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::refusals::{
    DOCS, QUERY_D1, lock_documents, raw_get, refused_gates, start_recorded, wait_for_in_use,
};
use crate::data::lake::store_over;

/// Once a request acquires its `query_slot`, a later 504 from a slow DB query
/// (blocked on a table lock past `request_timeout`) must NOT be misattributed
/// to `liberty.admission.refused`.
#[sqlx::test]
async fn post_acquire_504_is_not_attributed_to_a_gate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let options = StoreOptions {
        statement_timeout: Duration::from_secs(5),
        idle_in_transaction_timeout: Duration::from_secs(10),
        ..StoreOptions::TEST
    };
    let store = store_over(
        pool.max_connections(4).connect_lazy_with(connect.clone()),
        &options,
        &DOCS,
    )
    .await;
    let limits = HttpLimits {
        request_timeout: Duration::from_millis(800),
        ..TEST_LIMITS
    };
    let (server, recorder, gates) = start_recorded(store, &limits).await;
    let lock = lock_documents(&connect).await;

    let base = server.base_url.clone();
    let query_task = tokio::spawn(async move { raw_get(&base, QUERY_D1).await });
    // Confirm the query acquired its slot (and therefore is running past admission).
    wait_for_in_use(&gates, GateKind::QuerySlot, 1).await;

    let status = query_task.await.unwrap();
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        refused_gates(&recorder),
        Vec::<&'static str>::new(),
        "post-acquire 504 must not increment liberty.admission.refused"
    );

    drop(lock);
    server.shutdown().await;
}
