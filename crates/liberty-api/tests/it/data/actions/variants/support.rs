//! Shared HTTP helpers for content variant action and query tests.

use http::StatusCode;
use liberty_core::{DocumentId, VariantId};
use liberty_mutate::VariantBundle;
use liberty_testkit::TestServer;
use serde_json::{Value, json};

use crate::data::actions::support::act_at;
use crate::data::lake::{ADMIN, HOST};

pub(super) const V: &str = "2025-08-18";

pub(super) async fn post(server: &TestServer, body: &Value) -> (StatusCode, Value) {
    act_at(server, V, body, &[ADMIN]).await
}

pub(super) async fn ok_actions(server: &TestServer, txn: &str, actions: Value) {
    let body = json!({"actions": actions, "transactionId": txn});
    let (status, answer) = post(server, &body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"transactionId": txn}));
}

pub(super) fn var_doc_id(pub_id: &str, vid: &str, bundle: &VariantBundle) -> String {
    let p: DocumentId = pub_id.parse().unwrap();
    let v: VariantId = vid.parse().unwrap();
    bundle.document_id(&p, &v).unwrap().to_string()
}

pub(super) async fn query_raw(
    server: &TestServer,
    groq: &str,
    extra_params: &str,
) -> (StatusCode, Value) {
    let path = format!("/v{V}/data/query/d1?perspective=raw{extra_params}");
    let body = json!({"query": groq}).to_string();
    let resp = server.send("POST", HOST, &path, &[ADMIN], &body).await;
    (resp.status, resp.json())
}

/// The hosted text of a missing document (oracle `variant-documents`).
pub(super) fn assert_item_not_found(answer: &Value) {
    assert!(
        answer["error"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("was not found")),
        "expected 'was not found' in the description: {answer}"
    );
}
