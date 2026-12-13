//! What the actions tests share: an actions request as `@sanity/client`
//! sends it, and a document read back.

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};

use crate::data::lake::{ADMIN, HOST};

/// The API version Studio sends actions at.
pub(super) const STUDIO: &str = "2025-02-19";

/// `actions` as one request at [`STUDIO`], as transaction `txn`.
pub(super) async fn act(server: &TestServer, txn: &str, actions: Value) -> (StatusCode, Value) {
    let body = json!({"actions": actions, "transactionId": txn});
    act_at(server, STUDIO, &body, &[ADMIN]).await
}

/// `body` posted at API `version` with `headers`.
pub(super) async fn act_at(
    server: &TestServer,
    version: &str,
    body: &Value,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let path = format!("/v{version}/data/actions/d1?tag=sanity.studio");
    let response = server
        .send("POST", HOST, &path, headers, &body.to_string())
        .await;
    let json = serde_json::from_slice(&response.body).unwrap_or_else(|error| {
        let text = String::from_utf8_lossy(&response.body);
        panic!(
            "the answer ({}) is not JSON: {error}: {text}",
            response.status
        )
    });
    (response.status, json)
}

/// The stored document `id`, or `null`.
pub(super) async fn doc(server: &TestServer, id: &str) -> Value {
    let response = server
        .request(
            "GET",
            HOST,
            &format!("/v{STUDIO}/data/doc/d1/{id}"),
            &[ADMIN],
        )
        .await;
    response.json()["documents"][0].clone()
}

/// Asserts `answer` refuses action `index` as the hosted API does (oracle
/// `document-actions`): an invalid action is `httpBadRequest` "action index
/// N: …"; a mutation it wrote fails as a `mutationError` with `kind` as the
/// item at `index`; any other refusal is `kind` alone.
pub(super) fn assert_refused(answer: &Value, kind: &str, index: usize) {
    let error = &answer["error"];
    assert!(error["description"].is_string(), "{answer}");
    if kind == "httpBadRequest" {
        assert_eq!(error["type"], kind, "{answer}");
        let prefix = format!("action index {index}: ");
        assert!(
            error["description"]
                .as_str()
                .is_some_and(|text| text.starts_with(&prefix)),
            "{answer}"
        );
    } else if error["type"] == "mutationError" {
        assert_eq!(error["items"][0]["index"], index, "{answer}");
        assert_eq!(error["items"][0]["error"]["type"], kind, "{answer}");
    } else {
        assert_eq!(error["type"], kind, "{answer}");
        assert!(error.get("items").is_none(), "{answer}");
    }
}
