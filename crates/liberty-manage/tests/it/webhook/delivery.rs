//! A delivery's headers and its signature (MGMT-R §5.1, §5.2).

use liberty_core::{DatasetName, ProjectId, TransactionId, WebhookId};
use liberty_manage::webhook::{Delivery, Operation, WebhookConfig};
use serde_json::json;

use super::{base, config, doc, id, millis};

#[test]
fn signature_matches_sanity_webhook_package_vector() {
    // MGMT-R §5.1: the construction of `@sanity/webhook` 4.0.4's
    // `encodeSignatureHeader`, computed for this input with Node's `crypto`.
    let hook = config(
        json!({"dataset": "*", "url": "https://a.example", "apiVersion": "v1",
        "rule": {"on": ["create"]}, "secret": "liberty-test-secret"}),
    );
    let signer = hook.signer().unwrap_or_else(|| panic!("a secret signs"));
    let header = signer
        .sign(
            millis(1_700_000_000_000),
            br#"{"_id":"doc-1","_type":"post"}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        header.to_str().ok(),
        Some("t=1700000000000,v1=iAxsUD8XANk0Q5B7DndTftIhJuBEylPaIn-Zs1kfGP0")
    );
    assert!(header.is_sensitive());
}

fn delivery_headers(hook: &WebhookConfig) -> http::HeaderMap {
    let (webhook, project): (WebhookId, ProjectId) = (
        "hook1".parse().unwrap_or_else(|e| panic!("{e}")),
        "p1".parse().unwrap_or_else(|e| panic!("{e}")),
    );
    let dataset: DatasetName = "production".parse().unwrap_or_else(|e| panic!("{e}"));
    let transaction: TransactionId = "tx1".parse().unwrap_or_else(|e| panic!("{e}"));
    let signer = hook.signer();
    let delivery = Delivery {
        webhook: &webhook,
        project: &project,
        dataset: &dataset,
        document: &id("post-1"),
        operation: Operation::Update,
        transaction: &transaction,
        transaction_time: millis(1_700_000_000_123),
        idempotency_key: "msg-1",
        headers: &hook.headers,
        signer: signer.as_ref(),
        sent_at: millis(1_700_000_001_000),
    };
    let request = delivery
        .request(&doc(json!({"_id": "post-1"})), 1 << 20)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(request.body, br#"{"_id":"post-1"}"#);
    request.headers
}

#[test]
fn delivery_headers_complete() {
    let hook = config(json!({"dataset": "production", "url": "https://a.example",
        "apiVersion": "v1", "rule": {"on": ["update"]}, "secret": "s",
        "headers": {"Authorization": "Bearer t", "sanity-operation": "forged"}}));
    let headers = delivery_headers(&hook);
    let expected = [
        ("idempotency-key", "msg-1"),
        ("content-type", "application/json"),
        ("user-agent", "Sanity.io webhook delivery"),
        ("sanity-transaction-id", "tx1"),
        ("sanity-transaction-time", "2023-11-14T22:13:20.123Z"),
        ("sanity-dataset", "production"),
        ("sanity-document-id", "post-1"),
        ("sanity-project-id", "p1"),
        ("sanity-webhook-id", "hook1"),
        ("sanity-operation", "update"),
        ("authorization", "Bearer t"),
    ];
    for (name, value) in expected {
        assert_eq!(
            headers.get(name).and_then(|v| v.to_str().ok()),
            Some(value),
            "{name}"
        );
    }
    assert!(
        headers
            .get("authorization")
            .is_some_and(http::HeaderValue::is_sensitive)
    );
    let signature = headers
        .get("sanity-webhook-signature")
        .and_then(|v| v.to_str().ok());
    assert!(signature.is_some_and(|s| s.starts_with("t=1700000001000,v1=")));
    assert_eq!(headers.len(), expected.len() + 1);
}

#[test]
fn hook_without_secret_sends_no_signature_header() {
    let hook = config(base(json!({"on": ["update"]})));
    assert!(hook.signer().is_none());
    assert!(!delivery_headers(&hook).contains_key("sanity-webhook-signature"));
}
