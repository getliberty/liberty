//! A 2026-07-28 client confirms a destructive call by round trip: the
//! first call answers `InputRequiredResult` with a sealed state, the retry
//! carries the state and the person's answer. The state opens only for the
//! same token, tool and arguments, and only within `confirm_ttl`, and it
//! carries the row the question was about.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use liberty_core::{Limits, McpLimits};
use liberty_mcp::{DiscoveryScope, McpConfig};
use rmcp::RoleClient;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, InputRequiredResult, JsonObject, ProtocolVersion,
};
use rmcp::service::RunningService;
use serde_json::{Value, json};

use crate::confirm::{answered, pipeline, pipeline_of};
use crate::support::{Client, FakeGateway, connect_configured, connect_with, typed};

fn stateless(client: Client) -> Client {
    Client {
        protocol: Some(ProtocolVersion::V_2026_07_28),
        ..client
    }
}

fn arguments(value: Value) -> JsonObject {
    let Value::Object(arguments) = value else {
        panic!("arguments must be an object")
    };
    arguments
}

/// The first round of `dataset_delete` with `args`: its input request.
async fn first_round(
    connected: &RunningService<RoleClient, Client>,
    args: Value,
) -> InputRequiredResult {
    let request = CallToolRequestParams::new("dataset_delete").with_arguments(arguments(args));
    match connected
        .call_tool_once(request)
        .await
        .expect("first round")
    {
        CallToolResponse::InputRequired(input) => input,
        other => panic!("expected input_required, got {other:?}"),
    }
}

/// The retry with `state` and the answer `production`, with `args`.
async fn retry(
    connected: &RunningService<RoleClient, Client>,
    state: String,
    args: Value,
) -> Result<CallToolResponse, rmcp::ServiceError> {
    let answer = serde_json::to_value(typed("production")).expect("answer");
    let request = CallToolRequestParams::new("dataset_delete")
        .with_arguments(arguments(args))
        .with_request_state(state)
        .with_input_responses([("confirm".to_owned(), answer)].into());
    connected.call_tool_once(request).await
}

#[tokio::test]
async fn destructive_confirmed_through_stateless_round_trip_runs_once() {
    let gateway = pipeline("pa");
    let client = stateless(Client::answering(typed("production")));
    let connected = connect_with(gateway.clone(), client.clone(), McpLimits::DEFAULT).await;
    let result = crate::support::call(&connected, "dataset_delete", json!({}))
        .await
        .expect("call");
    assert_eq!(result.is_error, Some(false), "{result:?}");
    assert_eq!(gateway.confirms(), [None, Some(answered())]);
    assert_eq!(
        *client.asked.lock().expect("lock"),
        ["dataset.delete deletes production in pa/production. Type its id to confirm."]
    );
}

#[tokio::test]
async fn round_trip_state_opens_only_for_the_same_arguments() {
    let gateway = pipeline("pa");
    let client = stateless(Client::answering(typed("production")));
    let connected = connect_with(gateway.clone(), client, McpLimits::DEFAULT).await;
    let input = first_round(&connected, json!({"a": 1, "b": 2})).await;
    let state = input.request_state.expect("a sealed state");
    let other = retry(&connected, state.clone(), json!({"a": 1, "b": 3})).await;
    assert!(other.is_err(), "other arguments: {other:?}");
    let tampered = retry(&connected, format!("{state}x"), json!({"a": 1, "b": 2})).await;
    assert!(tampered.is_err(), "tampered state: {tampered:?}");
    assert_eq!(gateway.confirms(), [None], "nothing ran confirmed");
    let reordered = retry(&connected, state, json!({"b": 2, "a": 1})).await;
    assert!(
        matches!(reordered, Ok(CallToolResponse::Complete(ref r)) if r.is_error == Some(false)),
        "the same arguments in another key order: {reordered:?}"
    );
    assert_eq!(gateway.confirms(), [None, Some(answered())]);
}

#[tokio::test]
async fn round_trip_state_expires() {
    let gateway = pipeline("pa");
    let client = stateless(Client::answering(typed("production")));
    let limits = McpLimits {
        confirm_ttl: Duration::from_millis(1),
        ..McpLimits::DEFAULT
    };
    let connected = connect_with(gateway.clone(), client, limits).await;
    let input = first_round(&connected, json!({})).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let expired = retry(&connected, input.request_state.expect("state"), json!({})).await;
    assert!(expired.is_err(), "{expired:?}");
    assert_eq!(gateway.confirms(), [None]);
}

#[tokio::test]
async fn stateless_client_without_elicitation_is_refused_and_nothing_runs() {
    let gateway = pipeline("pa");
    let connected = connect_with(
        gateway.clone(),
        stateless(Client::default()),
        McpLimits::DEFAULT,
    )
    .await;
    let result = crate::support::call(&connected, "dataset_delete", json!({}))
        .await
        .expect("call");
    assert_eq!(
        crate::support::error_code(&result),
        "confirmation_unavailable"
    );
    assert_eq!(gateway.confirms(), [None]);
}

#[tokio::test]
async fn round_trip_answer_about_a_recreated_row_is_stale() {
    let row = Arc::new(AtomicI64::new(1));
    let gateway = pipeline_of("pa", Arc::clone(&row));
    let client = stateless(Client::answering(typed("production")));
    let connected = connect_with(gateway.clone(), client, McpLimits::DEFAULT).await;
    let input = first_round(&connected, json!({})).await;
    row.store(2, Ordering::SeqCst);
    let replayed = retry(&connected, input.request_state.expect("state"), json!({})).await;
    let Ok(CallToolResponse::Complete(result)) = replayed else {
        panic!("{replayed:?}");
    };
    assert_eq!(crate::support::error_code(&result), "confirmation_stale");
    assert_eq!(
        gateway.confirms(),
        [None, Some(answered())],
        "the sealed row came back, and the pipeline refused it"
    );
}

#[tokio::test]
async fn discovery_never_accepts_confirmation_state() {
    let gateway = FakeGateway::ok();
    let config = McpConfig::discovery(&Limits::DEFAULT, DiscoveryScope::Admin).expect("config");
    let client = connect_configured(gateway.clone(), stateless(Client::default()), config).await;
    let request = CallToolRequestParams::new("project_list").with_request_state("stale".to_owned());
    let refused = client
        .call_tool_once(request)
        .await
        .expect_err("read-only tools cannot retry");
    assert!(refused.to_string().contains("read-only"), "{refused}");
    assert!(gateway.seen().is_empty(), "the gateway was reached");
}
