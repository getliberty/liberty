//! The Postgres-backed recorded server of the OBS-5 query and database
//! telemetry tests and the OBS-9 write path tests (`telemetry_write`) (spans and events: `liberty_testkit::TraceCapture`).

use std::sync::Arc;

use liberty_api::telemetry::{Telemetry, pool_observer};
use liberty_core::Limits;
use liberty_store::{Store, StoreOptions};
use liberty_testkit::{CapturingRecorder, TestServer, builder_with_store, spawn_server};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN_TOKEN, TestTokens, store_over};

/// Seeds `p1/d1` with `docs`, attaches `CapturingRecorder` to both API
/// telemetry and the store's `PoolObserver`, and spawns a `TestServer`.
pub(crate) async fn observed_server(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    docs: &[&str],
) -> (TestServer, Store, Arc<CapturingRecorder>) {
    let seeded = store_over(
        pool.connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        docs,
    )
    .await;
    let recorder = Arc::new(CapturingRecorder::default());
    let store = seeded.with_pool_observer(pool_observer(recorder.clone()));
    let telemetry = Telemetry::new(recorder.clone(), Limits::DEFAULT.telemetry);
    let state = builder_with_store(store.clone())
        .auth(Arc::new(TestTokens(&[ADMIN_TOKEN])))
        .telemetry(telemetry)
        .build()
        .unwrap();
    let server = spawn_server(state).await;
    (server, store, recorder)
}
