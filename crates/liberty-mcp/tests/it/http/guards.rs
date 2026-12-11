//! What the HTTP service refuses before any tool runs: a request without a
//! valid bearer token (401), a foreign `Host` or `Origin` (403), a body
//! over the cap (413), and a configuration that would allow every host.

use std::sync::atomic::Ordering;

use http::StatusCode;
use http::header::{AUTHORIZATION, ORIGIN, WWW_AUTHENTICATE};
use liberty_core::{Limits, McpLimits};
use liberty_mcp::{HttpConfig, McpConfig, RequestStateKey, streamable_http};
use serde_json::{Value, json};

use super::support::{
    OLD, STUDIO, body_of, http_config, json_of, post, post_as, post_at, rpc, send, send_to,
    service_with,
};
use crate::support::{Client, FakeGateway, config, connect};

#[tokio::test]
async fn http_requires_bearer_token() {
    let gateway = FakeGateway::ok();
    let missing = send(&gateway, post(), "tools/list", json!({})).await;
    let refused = send(&gateway, post_as(OLD, "bad"), "tools/list", json!({})).await;
    gateway.revoked.store(true, Ordering::SeqCst);
    let revoked = send(
        &gateway,
        post_as(OLD, "good"),
        "tools/call",
        json!({"name": "cors_list", "arguments": {}}),
    )
    .await;
    for response in [missing, refused, revoked] {
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[WWW_AUTHENTICATE],
            r#"Bearer realm="liberty""#
        );
        assert!(
            body_of(response).await.is_empty(),
            "a 401 says nothing about why"
        );
    }
    assert!(gateway.seen().is_empty(), "nothing ran");
}

#[tokio::test]
async fn http_rejects_foreign_origin() {
    let gateway = FakeGateway::ok();
    let foreign = post_as(OLD, "good").header(ORIGIN, "https://evil.example");
    let response = send(&gateway, foreign, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let studio = post_as(OLD, "good").header(ORIGIN, STUDIO);
    let response = send(&gateway, studio, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn empty_origin_list_refuses_every_origin() {
    let gateway = FakeGateway::ok();
    let http = HttpConfig {
        allowed_origins: Vec::new(),
        ..http_config()
    };
    let list = || rpc("tools/list", &json!({}));
    let any_origin = post_as(OLD, "good").header(ORIGIN, STUDIO);
    let service = || service_with(gateway.clone(), http.clone(), McpLimits::DEFAULT);
    let response = send_to(service(), any_origin, list()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let not_a_browser = send_to(service(), post_as(OLD, "good"), list()).await;
    assert_eq!(not_a_browser.status(), StatusCode::OK);
}

#[tokio::test]
async fn http_rejects_foreign_host() {
    let gateway = FakeGateway::ok();
    let rebound = post_at("evil.example", OLD).header(AUTHORIZATION, "Bearer good");
    let response = send(&gateway, rebound, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn empty_host_list_is_refused_at_startup() {
    let http = HttpConfig {
        allowed_hosts: Vec::new(),
        ..http_config()
    };
    let built = streamable_http(FakeGateway::ok(), http, &config(McpLimits::DEFAULT));
    assert!(
        matches!(built, Err(liberty_mcp::Error::NoAllowedHosts)),
        "an empty host list would allow every host"
    );
}

#[test]
fn request_cap_below_the_largest_spec_is_refused_at_startup() {
    let mut limits = Limits::DEFAULT;
    limits.graphql.max_spec_bytes = limits.mcp.max_request_bytes;
    let built = McpConfig::new(&limits, RequestStateKey::new([7; 32]));
    assert!(
        matches!(built, Err(liberty_mcp::Error::Limits(_))),
        "a deploy the GraphQL limit admits would get 413 over MCP"
    );
}

#[tokio::test]
async fn oversized_body_is_refused() {
    let gateway = FakeGateway::ok();
    let limits = McpLimits {
        max_request_bytes: McpLimits::ENVELOPE_BYTES + 1024,
        ..McpLimits::DEFAULT
    };
    let padding = "x".repeat(limits.max_request_bytes);
    let body = rpc(
        "tools/call",
        &json!({"name": "cors_list", "arguments": {"padding": padding}}),
    );
    let service = service_with(gateway.clone(), http_config(), limits);
    let response = send_to(service, post_as(OLD, "good"), body).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let small = rpc("tools/list", &json!({}));
    let service = service_with(gateway.clone(), http_config(), limits);
    let response = send_to(service, post_as(OLD, "good"), small).await;
    assert_eq!(response.status(), StatusCode::OK, "a body within the cap");
    assert!(gateway.seen().is_empty(), "nothing ran");
}

#[tokio::test]
async fn http_offers_the_same_tools_as_stdio_and_runs_calls() {
    let gateway = FakeGateway::ok();
    let response = send(&gateway, post_as(OLD, "good"), "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = json_of(response).await;
    let over_http: Vec<Value> = answer["result"]["tools"].as_array().expect("tools").clone();
    let stdio = connect(FakeGateway::ok(), Client::default()).await;
    let over_stdio = serde_json::to_value(stdio.list_all_tools().await.expect("tools/list"))
        .expect("tools as JSON");
    assert_eq!(Value::Array(over_http), over_stdio);

    let response = send(
        &gateway,
        post_as(OLD, "good"),
        "tools/call",
        json!({"name": "cors_list", "arguments": {}}),
    )
    .await;
    let answer = json_of(response).await;
    assert_eq!(answer["result"]["isError"], json!(false), "{answer}");
    assert_eq!(gateway.seen().len(), 1, "the call ran once");
}

#[tokio::test]
async fn missing_listener_address_cannot_run_a_tool() {
    let gateway = FakeGateway::ok();
    let mut request = post_as(OLD, "good");
    request
        .extensions_mut()
        .unwrap()
        .remove::<liberty_core::ClientAddress>();
    let response = send(&gateway, request, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[test]
fn local_content_cannot_be_mounted_over_http() {
    let scope = liberty_mcp::DiscoveryScope::ProjectContent("p1".parse().unwrap());
    let config = McpConfig::discovery(&Limits::DEFAULT, scope).unwrap();
    let service = streamable_http(FakeGateway::ok(), http_config(), &config);
    assert!(matches!(service, Err(liberty_mcp::Error::LocalContentOnly)));
}
