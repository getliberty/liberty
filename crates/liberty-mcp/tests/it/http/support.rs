//! The service under test, and requests to it as a 2025-11-25 client
//! without a session or a 2026-07-28 client sends them.

use std::sync::Arc;

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST};
use http::{Request, request::Builder};
use http_body_util::{BodyExt, Full};
use liberty_core::{ClientAddress, McpLimits};
use liberty_mcp::{HttpConfig, HttpResponse, McpHttpService, streamable_http};
use serde_json::{Value, json};
use tower::Service;

use crate::support::{FakeGateway, config};

pub(super) const STUDIO: &str = "https://studio.example";

/// Where the service under test answers from.
pub(super) fn http_config() -> HttpConfig {
    HttpConfig {
        allowed_hosts: vec!["localhost".to_owned()],
        allowed_origins: vec![format!("{STUDIO}:443")],
    }
}

pub(super) fn service(gateway: Arc<FakeGateway>) -> McpHttpService<FakeGateway> {
    service_with(gateway, http_config(), McpLimits::DEFAULT)
}

pub(super) fn service_with(
    gateway: Arc<FakeGateway>,
    http: HttpConfig,
    limits: McpLimits,
) -> McpHttpService<FakeGateway> {
    streamable_http(gateway, http, &config(limits)).expect("service")
}

/// A POST to the endpoint speaking `version`, with the bearer `token`.
pub(super) fn post_as(version: &str, token: &str) -> Builder {
    post_at("localhost", version).header(AUTHORIZATION, format!("Bearer {token}"))
}

/// A POST to the endpoint at `host` speaking `version`, without
/// credentials.
pub(super) fn post_at(host: &str, version: &str) -> Builder {
    Request::post("http://localhost/mcp")
        .extension(ClientAddress::of(std::net::Ipv4Addr::LOCALHOST.into()))
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", version)
}

/// A POST as a 2025-11-25 client sends one without a session.
pub(super) fn post() -> Builder {
    post_at("localhost", OLD)
}

pub(super) const OLD: &str = "2025-11-25";
pub(super) const STATELESS: &str = "2026-07-28";

/// The JSON-RPC request `method(params)`.
pub(super) fn rpc(method: &str, params: &Value) -> Bytes {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    Bytes::from(body.to_string())
}

/// `request` with `body`, answered by `service`.
pub(super) async fn send_to(
    mut service: McpHttpService<FakeGateway>,
    request: Builder,
    body: Bytes,
) -> HttpResponse {
    let request = request.body(Full::new(body)).expect("request");
    service.call(request).await.expect("infallible")
}

/// `request` with the JSON-RPC body `method(params)`, answered by the
/// default service over `gateway`.
pub(super) async fn send(
    gateway: &Arc<FakeGateway>,
    request: Builder,
    method: &str,
    params: Value,
) -> HttpResponse {
    send_to(service(Arc::clone(gateway)), request, rpc(method, &params)).await
}

pub(super) async fn body_of(response: HttpResponse) -> Bytes {
    response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
}

pub(super) async fn json_of(response: HttpResponse) -> Value {
    serde_json::from_slice(&body_of(response).await).expect("a JSON-RPC answer")
}
