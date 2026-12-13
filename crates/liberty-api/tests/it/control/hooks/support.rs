//! A server whose management plane reads the token table and seals with a
//! key file of its own, and the calls the tests make.

use std::sync::Arc;

use liberty_auth::TokenAuthenticator;
use liberty_core::{AuthLimits, Limits};
use liberty_manage::Service;
use liberty_manage::secrets::KeyProvider;
use liberty_store::Store;
use liberty_testkit::{TestResponse, TestServer, builder_with_store, key_provider, spawn_server};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;

use crate::data::lake::GLOBAL_HOST;

pub(super) const HOOKS: &str = "/v2025-08-04/hooks/projects/p1";

/// Whether the server has a key file.
#[derive(Clone, Copy)]
pub(super) enum Keys<'a> {
    /// A key file whose key is registered as the active key (in the
    /// database `connect` reaches), as `liberty key init` leaves it.
    File(&'a PgConnectOptions),
    None,
}

/// Registers `keys`' primary key as the active key in `pool`'s database,
/// as `liberty key init` leaves it.
pub(crate) async fn register(pool: &PgPool, keys: &dyn KeyProvider) {
    sqlx::query("INSERT INTO key_registry (key_id, state) VALUES ($1, 'active')")
        .bind(keys.primary().as_str())
        .execute(pool)
        .await
        .unwrap();
}

/// A server over `store`, sealing with a key file when `keys` says so.
pub(super) async fn server(store: Store, keys: Keys<'_>) -> TestServer {
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let service = Service::for_store(&store, Limits::DEFAULT.management).unwrap();
    let service = match keys {
        Keys::File(connect) => {
            let keys = key_provider();
            register(
                &PgPool::connect_with(connect.clone()).await.unwrap(),
                &*keys,
            )
            .await;
            service.with_keys(keys)
        }
        Keys::None => service,
    };
    let state = builder_with_store(store)
        .auth(Arc::new(auth))
        .management_service(&Limits::DEFAULT, Arc::new(service))
        .build()
        .unwrap();
    spawn_server(state).await
}

/// `method path` on the global host with `token`, sending `body`.
pub(super) async fn call(
    server: &TestServer,
    method: &str,
    path: &str,
    token: &str,
    body: &Value,
) -> TestResponse {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    server
        .send(method, GLOBAL_HOST, path, &headers, &body)
        .await
}

/// A create body: a public address (no DNS lookup), every dataset.
pub(super) fn create_body(name: &str) -> Value {
    json!({
        "type": "document", "name": name, "dataset": "*",
        "url": "https://93.184.215.14/in", "apiVersion": "v2021-03-25",
        "rule": {"on": ["create", "update"], "filter": "_type == \"post\""},
    })
}
