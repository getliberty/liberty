//! The proxy's listener: accepts TCP, terminates TLS, serves HTTP/2 or
//! HTTP/1.1 (with upgrades) on each connection through the proxy.

use std::{
    net::SocketAddr,
    sync::{Arc, PoisonError},
    time::Duration,
};

use anyhow::Context as _;
use camino::Utf8PathBuf;
use hyper::service::service_fn;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::{
    access_log::{AccessLog, LogFailure, RefusedHosts},
    forward::Forwarder,
    tls,
    upstream::Upstream,
};
use crate::intercept::test_ca::TestCa;

const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Where the proxy listens, where it forwards to and where it logs.
#[derive(Clone, Debug)]
pub struct ProxyConfig {
    pub listen: SocketAddr,
    /// The upstream origin, e.g. `http://127.0.0.1:7350`.
    pub upstream: String,
    pub log_path: Utf8PathBuf,
    /// Built `dev/preview-iframe/dist/` directory served locally for
    /// [`PREVIEW_HOST`](crate::intercept::PREVIEW_HOST); `None` outside Studio
    /// e2e runs.
    pub preview_dir: Option<Utf8PathBuf>,
}

/// A running proxy. It serves until the Tokio runtime shuts down.
#[derive(Clone, Debug)]
pub struct ProxyHandle {
    /// The bound address (useful with port 0).
    pub addr: SocketAddr,
    /// Server names whose handshake was refused because they are not intercepted.
    pub refused_hosts: RefusedHosts,
    log_failure: LogFailure,
}

impl ProxyHandle {
    /// Fails if the proxy could not write a line of its log: the access log the
    /// run relies on is then incomplete.
    pub fn check_log(&self) -> anyhow::Result<()> {
        match self
            .log_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
        {
            Some(failure) => anyhow::bail!("the access log is incomplete: {failure}"),
            None => Ok(()),
        }
    }
}

/// Binds the proxy and starts serving in the background.
pub async fn start_proxy(ca: &TestCa, cfg: ProxyConfig) -> anyhow::Result<ProxyHandle> {
    let upstream = Upstream::parse(&cfg.upstream)?;
    start(ca, cfg, upstream).await
}

/// Confined Studio sessions only. The standalone command retains its
/// HTTP upstream policy.
pub(crate) async fn start_session_proxy(
    ca: &TestCa,
    cfg: ProxyConfig,
) -> anyhow::Result<ProxyHandle> {
    let upstream = Upstream::local_tls(&cfg.upstream, ca)?;
    start(ca, cfg, upstream).await
}

async fn start(ca: &TestCa, cfg: ProxyConfig, upstream: Upstream) -> anyhow::Result<ProxyHandle> {
    let access_log = Arc::new(AccessLog::create(&cfg.log_path)?);
    let acceptor = tls::acceptor(ca, Arc::clone(&access_log))?;
    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("binding the proxy to {}", cfg.listen))?;
    let addr = listener.local_addr().context("reading the proxy address")?;
    let refused_hosts = access_log.refused_hosts();
    let log_failure = access_log.log_failure();
    let forward = Forwarder::new(upstream, Arc::clone(&access_log), cfg.preview_dir);
    tokio::spawn(accept_loop(listener, acceptor, forward, access_log));
    Ok(ProxyHandle {
        addr,
        refused_hosts,
        log_failure,
    })
}

async fn accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    forward: Forwarder,
    access_log: Arc<AccessLog>,
) {
    loop {
        match listener.accept().await {
            Ok((tcp, peer)) => {
                let connection = serve(tcp, acceptor.clone(), forward.clone());
                let access_log = Arc::clone(&access_log);
                tokio::spawn(async move {
                    if let Err(error) = connection.await {
                        access_log.log(format_args!("connection from {peer}: {error:#}"));
                    }
                });
            }
            Err(error) => {
                // Usually descriptor exhaustion: back off instead of spinning.
                access_log.log(format_args!("accepting a connection failed: {error}"));
                tokio::time::sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

async fn serve(tcp: TcpStream, acceptor: TlsAcceptor, forward: Forwarder) -> anyhow::Result<()> {
    let tls = acceptor.accept(tcp).await.context("TLS handshake")?;
    let service = service_fn(move |request| forward.clone().handle(request));
    auto::Builder::new(TokioExecutor::new())
        .serve_connection_with_upgrades(TokioIo::new(tls), service)
        .await
        .map_err(|error| anyhow::Error::from_boxed(error).context("serving HTTP"))
}
