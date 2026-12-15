//! Application states for tests, and the builders behind them for a test
//! that changes a field.

use std::sync::Arc;
use std::time::Duration;

use liberty_api::{AppState, AppStateBuilder};
use liberty_auth::NoTokens;
use liberty_core::{HttpLimits, Limits};
use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};

/// Limits for tests: the defaults with a 10 s timeout and a 200 ms
/// listener keep-alive (so a test sees one without waiting 15 s); the
/// query slots follow the store's pool (`liberty_api::PoolPartition`), as
/// in the server. The shutdown grace is longer than
/// `TestServer::shutdown` waits, so a response stream that outlives its
/// client still fails that test instead of being closed by the server.
pub const TEST_LIMITS: HttpLimits = HttpLimits {
    request_timeout: Duration::from_secs(10),
    keep_alive: Duration::from_millis(200),
    shutdown_grace: Duration::from_secs(60),
    ..Limits::DEFAULT.http
};

/// A state for tests that never reach the database (routing, CORS, error
/// shapes): the store's pool points at a closed port and connects lazily,
/// so any query fails loudly instead of touching a real database. No
/// tokens, localhost hosts, the default CORS policy.
pub fn offline_state() -> AppState {
    build(offline_builder())
}

/// The builder of [`offline_state`].
pub fn offline_builder() -> AppStateBuilder {
    let store = Store::connect_lazy(&StoreConfig {
        database_url: DatabaseUrl::new("postgres://offline@127.0.0.1:1/offline".to_owned()),
        max_connections: 1,
        acquire_timeout: Duration::from_millis(100),
        options: StoreOptions::TEST,
    })
    .expect("a lazy pool never fails to build");
    builder_with_store(store)
}

/// A state over `store` with the defaults of [`offline_state`].
pub fn state_with_store(store: Store) -> AppState {
    build(builder_with_store(store))
}

/// The builder of [`state_with_store`].
pub fn builder_with_store(store: Store) -> AppStateBuilder {
    AppState::builder(store, Arc::new(NoTokens)).limits(TEST_LIMITS)
}

fn build(builder: AppStateBuilder) -> AppState {
    builder
        .build()
        .expect("the test defaults pass the builder's rules")
}
