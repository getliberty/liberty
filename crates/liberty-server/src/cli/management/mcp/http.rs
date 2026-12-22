//! Dedicated listener. A TLS proxy publishes its single MCP path.
//! Neither Studio routes nor a second scope share this socket.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use clap::Args;
use http::{StatusCode, uri::Authority};
use liberty_mcp::{HttpConfig, ManageGateway, McpConfig, streamable_http};
use tower_http::timeout::TimeoutLayer;

use super::{Auth, Listener, oauth, reload};
use crate::config::ProxyConfig;

#[derive(Debug, Args)]
pub(super) struct Options {
    /// Serve /mcp over HTTP at this socket behind a TLS proxy: loopback, or
    /// any address with `--trusted-proxies` naming that proxy.
    #[arg(long, env = "LIBERTY_MCP_HTTP", requires = "host")]
    pub(super) http: Option<SocketAddr>,
    /// Exact public Host accepted by this MCP listener, including any nonstandard port.
    #[arg(long, env = "LIBERTY_MCP_HOST", requires = "http")]
    pub(super) host: Option<Authority>,
    #[command(flatten)]
    pub(super) proxies: ProxyConfig,
}

pub(super) async fn serve(
    listener: Listener,
    gateway: Arc<ManageGateway<Auth>>,
    config: &McpConfig,
    resource: Option<&oauth::Resource>,
) -> anyhow::Result<()> {
    let http = HttpConfig {
        allowed_hosts: vec![listener.host.to_string()],
        allowed_origins: Vec::new(),
    };
    let service = streamable_http(gateway, http, config)?;
    let app = match resource {
        Some(resource) => resource.mount(service)?,
        None => Router::new().route_service(oauth::PATH, service),
    }
    .layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        listener.limits.request_timeout,
    ));
    let reload = resource
        .map(|r| reload::on_hangup(r.jwks.clone(), Arc::clone(&r.verifier)))
        .transpose()?;
    let served = listener.serve("MCP", app).await;
    if let Some(task) = reload {
        task.abort();
    }
    served
}
