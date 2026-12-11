//! A destructive call over HTTP: an older client cannot be asked (no
//! session) and is refused; a 2026-07-28 client confirms by round trip,
//! and its sealed state opens only for the token it was sealed for.

use std::sync::Arc;

use http::StatusCode;
use serde_json::{Value, json};

use super::support::{OLD, STATELESS, json_of, post_as, send};
use crate::confirm::{answered, pipeline};
use crate::support::{FakeGateway, typed};

/// `tools/call dataset_delete` params as a 2026-07-28 client with form
/// elicitation sends them, plus `extra`.
fn stateless_call(extra: Value) -> Value {
    let mut params = json!({
        "name": "dataset_delete",
        "arguments": {},
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": STATELESS,
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {"elicitation": {"form": {}}},
        },
    });
    if let (Value::Object(params), Value::Object(extra)) = (&mut params, extra) {
        params.extend(extra);
    }
    params
}

/// A `tools/call` POST of a 2026-07-28 client as `token`, which names its
/// method and tool in headers.
fn stateless_post(token: &str) -> http::request::Builder {
    post_as(STATELESS, token)
        .header("mcp-method", "tools/call")
        .header("mcp-name", "dataset_delete")
}

/// The first round as `token`: the sealed request state.
async fn first_round(gateway: &Arc<FakeGateway>, token: &str) -> String {
    let response = send(
        gateway,
        stateless_post(token),
        "tools/call",
        stateless_call(json!({})),
    )
    .await;
    let status = response.status();
    let answer = json_of(response).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["result"]["requestState"]
        .as_str()
        .unwrap_or_else(|| panic!("an input request with a state: {answer}"))
        .to_owned()
}

/// The retry as `token` with `state` and the answer `production`.
async fn retry(gateway: &Arc<FakeGateway>, token: &str, state: String) -> Value {
    let answer = serde_json::to_value(typed("production")).expect("answer");
    let params = stateless_call(json!({
        "requestState": state,
        "inputResponses": {"confirm": answer},
    }));
    let response = send(gateway, stateless_post(token), "tools/call", params).await;
    json_of(response).await
}

#[tokio::test]
async fn older_client_over_http_cannot_confirm_and_nothing_runs() {
    let gateway = pipeline("pa");
    let response = send(
        &gateway,
        post_as(OLD, "good"),
        "tools/call",
        json!({"name": "dataset_delete", "arguments": {}}),
    )
    .await;
    let answer = json_of(response).await;
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(text.starts_with("confirmation_unavailable: "), "{answer}");
    assert_eq!(gateway.confirms(), [None]);
}

#[tokio::test]
async fn stateless_client_over_http_confirms_by_round_trip() {
    let gateway = pipeline("pa");
    let state = first_round(&gateway, "good").await;
    let answer = retry(&gateway, "good", state).await;
    assert_eq!(answer["result"]["isError"], json!(false), "{answer}");
    assert_eq!(gateway.confirms(), [None, Some(answered())]);
}

#[tokio::test]
async fn state_sealed_for_one_token_is_refused_for_another() {
    let gateway = pipeline("pa");
    let state = first_round(&gateway, "good").await;
    let answer = retry(&gateway, "other", state).await;
    assert!(answer["error"].is_object(), "another token: {answer}");
    assert_eq!(gateway.confirms(), [None], "nothing ran confirmed");
}
