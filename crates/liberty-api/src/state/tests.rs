//! Tests of the builder's cross-field rules (the rules between limit
//! fields alone are `liberty_core::Limits::check`'s).

use std::sync::Arc;
use std::time::Duration;

use liberty_auth::NoTokens;
use liberty_core::Limits;
use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};

use super::*;

/// A store that never connects, whose transactions may sit
/// idle for `idle_in_transaction`.
fn store(idle_in_transaction: Duration) -> Store {
    Store::connect_lazy(&StoreConfig {
        database_url: DatabaseUrl::new("postgres://offline@127.0.0.1:1/offline".to_owned()),
        max_connections: 1,
        acquire_timeout: Duration::from_millis(100),
        options: StoreOptions {
            idle_in_transaction_timeout: idle_in_transaction,
            ..StoreOptions::TEST
        },
    })
    .unwrap()
}

fn builder(idle_in_transaction: Duration) -> AppStateBuilder {
    AppState::builder(store(idle_in_transaction), Arc::new(NoTokens))
}

const REQUEST: Duration = Limits::DEFAULT.http.request_timeout;

#[tokio::test]
async fn the_defaults_pass_with_an_idle_timeout_just_above_the_request_timeout() {
    assert!(builder(REQUEST + Duration::from_millis(1)).build().is_ok());
}

#[tokio::test]
async fn an_idle_in_transaction_timeout_within_the_request_timeout_is_refused() {
    let error = builder(REQUEST).build().unwrap_err();
    let reader = crate::ProjectReads::new(store(REQUEST), &Limits::DEFAULT);
    assert!(matches!(reader, Err(reason) if reason == error));
    assert_eq!(
        error,
        AppStateError::IdleInTransactionWithinRequest {
            idle_in_transaction: REQUEST,
            request: REQUEST,
        }
    );
    assert!(
        error.to_string().contains("idle_in_transaction_timeout"),
        "{error}"
    );
}
