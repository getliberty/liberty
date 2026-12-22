//! An isolated socket behind a TLS proxy, with the API's
//! connection limits, peer resolution and graceful shutdown.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use axum::Router;
use http::uri::Authority;
use liberty_api::{Transport, TrustedProxies, serve_router};
use liberty_core::{HttpLimits, Limits};
use tokio::net::TcpListener;

use crate::config::{FileLimit, ProxyConfig, connection_cap};
use crate::shutdown::{self, ShutdownSignals};

pub(super) struct Listener {
    address: SocketAddr,
    pub(super) host: Authority,
    proxies: TrustedProxies,
    pub(super) limits: HttpLimits,
    signals: ShutdownSignals,
}

impl Listener {
    pub(super) fn new(
        address: SocketAddr,
        host: Authority,
        proxies: &ProxyConfig,
        pool: u32,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            address.ip().is_loopback() || !proxies.trusted_proxies.is_empty(),
            "--http must bind a loopback address, or --trusted-proxies must name the TLS \
             reverse proxy in front of it"
        );
        anyhow::ensure!(
            !host.host().is_empty()
                && !host.as_str().contains(['@', '*'])
                && (host.host() == host.as_str() || host.port_u16().is_some()),
            "--host requires one hostname with an optional numeric port"
        );
        let signals = shutdown::install()?;
        let mut limits = Limits::DEFAULT.http;
        limits.max_connections = connection_cap(None, &limits, pool, FileLimit::raise()?)?;
        Ok(Self {
            address,
            host,
            proxies: proxies.trusted(),
            limits,
            signals,
        })
    }

    pub(super) async fn serve(mut self, name: &'static str, app: Router) -> anyhow::Result<()> {
        let listener = TcpListener::bind(self.address)
            .await
            .with_context(|| format!("bind {name} listener on {}", self.address))?;
        tracing::info!(listen = %listener.local_addr()?, host = %self.host, "{name} listening");
        serve_router(
            listener,
            Transport::Plain,
            app,
            self.limits,
            Arc::new(self.proxies),
            self.signals.received(),
        )
        .await
        .with_context(|| format!("serve {name} over HTTP"))
    }
}
