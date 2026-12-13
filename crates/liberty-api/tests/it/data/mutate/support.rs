//! What the mutate tests share: a mutate as `@sanity/client` sends it,
//! and a document read back.

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::Value;

use crate::data::lake::{ADMIN, HOST};

/// What `@sanity/client` sends with every mutate.
pub(super) const CLIENT_QUERY: &str = "returnIds=true&returnDocuments=true&visibility=sync";

pub(super) async fn mutate(server: &TestServer, query: &str, body: &Value) -> (StatusCode, Value) {
    mutate_at(server, "2025-02-19", query, body).await
}

/// [`mutate`] at API version `version`.
pub(super) async fn mutate_at(
    server: &TestServer,
    version: &str,
    query: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let path = format!("/v{version}/data/mutate/d1?{query}");
    let response = server
        .send("POST", HOST, &path, &[ADMIN], &body.to_string())
        .await;
    let json = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    (response.status, json)
}

pub(super) async fn doc(server: &TestServer, id: &str) -> Value {
    let response = server
        .request(
            "GET",
            HOST,
            &format!("/v2025-02-19/data/doc/d1/{id}"),
            &[ADMIN],
        )
        .await;
    response.json()["documents"][0].clone()
}
