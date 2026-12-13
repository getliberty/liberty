//! Shared HTTP helpers for content release action integration tests.

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};

use crate::data::actions::support::{STUDIO, act, act_at};
use crate::data::lake::{ADMIN, HOST};

/// Runs `actions` at `v2025-02-19`, asserting 200 OK and matching `transactionId`.
pub(super) async fn ok_act(server: &TestServer, txn: &str, actions: Value) {
    let (status, answer) = act(server, txn, actions).await;
    assert_eq!(status, StatusCode::OK, "{txn}: {answer}");
    assert_eq!(answer, json!({"transactionId": txn}));
}

/// Posts a raw request body to `/v2025-02-19/data/actions/d1` as administrator.
pub(super) async fn post_raw(server: &TestServer, body: &Value) -> (StatusCode, Value) {
    act_at(server, STUDIO, body, &[ADMIN]).await
}

/// Runs a GROQ query via POST at `v2025-02-19` with the given `perspective`
/// query parameter (or none when `None`) and optional `params`.
pub(super) async fn query_at(
    server: &TestServer,
    query: &str,
    params: Value,
    perspective: Option<&str>,
) -> (StatusCode, Value) {
    let path = match perspective {
        Some(p) => format!("/v{STUDIO}/data/query/d1?perspective={p}"),
        None => format!("/v{STUDIO}/data/query/d1"),
    };
    let body = json!({"query": query, "params": params}).to_string();
    let response = server
        .send(
            "POST",
            HOST,
            &path,
            &[ADMIN, ("content-type", "application/json")],
            &body,
        )
        .await;
    (response.status, response.json())
}

/// Commits raw `/data/mutate` mutations at `v2025-02-19` as administrator.
pub(super) async fn mutate_raw(
    server: &TestServer,
    txn: &str,
    mutations: Value,
) -> (StatusCode, Value) {
    let body = json!({"mutations": mutations, "transactionId": txn}).to_string();
    let response = server
        .send(
            "POST",
            HOST,
            &format!("/v{STUDIO}/data/mutate/d1"),
            &[ADMIN, ("content-type", "application/json")],
            &body,
        )
        .await;
    (response.status, response.json())
}
