//! [`serve`]: the accept loop, the connection builder and shutdown.

use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use liberty_core::HttpLimits;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::connection::{Retire, Timeouts};
use super::connector::Connector;
use super::handshake::HandshakeFailures;
use super::transport::Transport;
use crate::admission::GateKind;
use crate::admission::peer::{ConnectionCaps, ConnectionSlot, Refused, TrustedProxies};
use crate::routes::router;
use crate::state::AppState;
use crate::telemetry::{Recorder, Telemetry, record_refusal};

/// The wait after an accept failure that is not about one connection (out
/// of file descriptors), so the loop does not spin; `axum::serve` waits 1 s.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Serves `state`'s router on `listener` over `transport` until
/// `shutdown` completes, then lets open connections finish for up to
/// `shutdown_grace` and closes the rest. Fails only when the connection
/// cap can no longer be enforced.
pub async fn serve(
    listener: TcpListener,
    transport: Transport,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    let limits = state.limits;
    let trusted_proxies = Arc::clone(&state.trusted_proxies);
    let refusals = state.telemetry.shared_recorder();
    let presence = state.presence.clone();
    let shutdown = async move {
        shutdown.await;
        presence.shutdown();
    };
    serve_counted(
        listener,
        transport,
        router(state),
        &limits,
        trusted_proxies,
        refusals.as_ref(),
        shutdown,
    )
    .await
}

/// Serve an isolated router with the API's connection bounds and graceful shutdown.
/// Each request receives a [`liberty_core::ClientAddress`] resolved by the same
/// proxy policy. The router owns request deadlines and body limits.
pub async fn serve_router(
    listener: TcpListener,
    transport: Transport,
    app: Router,
    limits: HttpLimits,
    trusted_proxies: Arc<TrustedProxies>,
    shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    let uncounted = Telemetry::disabled();
    serve_counted(
        listener,
        transport,
        app,
        &limits,
        trusted_proxies,
        uncounted.recorder(),
        shutdown,
    )
    .await
}

/// [`serve_router`], counting the connections its caps close at accept on
/// `liberty.admission.refused` through `refusals`.
async fn serve_counted(
    listener: TcpListener,
    transport: Transport,
    app: Router,
    limits: &HttpLimits,
    trusted_proxies: Arc<TrustedProxies>,
    refusals: &dyn Recorder,
    shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    let connector = Connector {
        builder: builder(limits),
        app,
        transport,
        limits: *limits,
        timeouts: Timeouts {
            idle: limits.connection_idle_timeout,
            idle_close: limits.http2_keep_alive_timeout,
            stall: limits.response_write_stall,
            retire: Retire {
                age: limits.max_connection_age,
                requests: limits.max_requests_per_connection,
                grace: limits.shutdown_grace,
            },
        },
        handshake_failures: Arc::new(HandshakeFailures::new(Instant::now())),
        trusted_proxies: Arc::clone(&trusted_proxies),
    };
    let permits = Arc::new(Semaphore::new(limits.max_connections));
    let caps = ConnectionCaps::new(limits, Arc::clone(&trusted_proxies));
    let (closing, closing_rx) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let (stream, address, permit) = tokio::select! {
            () = &mut shutdown => break,
            accepted = accept(&listener, &permits, &caps, refusals) => accepted?,
            Some(finished) = connections.join_next() => {
                report(finished);
                continue;
            }
        };
        let connection = connector.clone().serve(stream, address, closing_rx.clone());
        connections.spawn(async move {
            connection.await;
            drop(permit);
        });
    }
    drop(listener);
    close(connections, &closing, limits.shutdown_grace).await;
    Ok(())
}

/// Starts every open connection's graceful shutdown, waits up to `grace`
/// for them to finish, then closes the rest.
async fn close(mut connections: JoinSet<()>, closing: &watch::Sender<bool>, grace: Duration) {
    closing.send_replace(true);
    let finished = tokio::time::timeout(grace, async {
        while let Some(finished) = connections.join_next().await {
            report(finished);
        }
    })
    .await;
    if finished.is_err() {
        tracing::warn!(
            open = connections.len(),
            "connections still open {grace:?} after the shutdown signal (listener streams); closing them"
        );
        connections.shutdown().await;
    }
}

/// Logs a connection task that panicked (a bug; the connection is gone).
fn report(finished: Result<(), tokio::task::JoinError>) {
    if let Err(error) = finished {
        tracing::error!(%error, "a connection task failed");
    }
}

/// The connection builder for `limits`: HTTP/1 and h2c, with hyper's timer.
fn builder(limits: &HttpLimits) -> Builder<TokioExecutor> {
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read_timeout)
        // At least hyper's minimum: `AppStateBuilder::build` refuses less.
        .max_buf_size(limits.http1_max_buf_bytes);
    builder
        .http2()
        .timer(TokioTimer::new())
        .max_concurrent_streams(limits.http2_max_concurrent_streams)
        .max_header_list_size(limits.http2_max_header_list_bytes)
        .keep_alive_interval(limits.http2_keep_alive_interval)
        .keep_alive_timeout(limits.http2_keep_alive_timeout);
    builder
}

/// The next connection, once a connection permit is free, with its
/// address, that permit and its [`ConnectionSlot`]: one of its address's
/// `max_connections_per_peer` and its network's, or for a trusted reverse
/// proxy one of the proxies' shared connections (`max_connections` minus
/// `direct_connection_reserve`). A connection past its cap is closed at
/// once, so neither one host, one network nor one client behind a proxy
/// can fill `max_connections` and stop the loop accepting anyone; the
/// last `light_peer_reserve` permits go only to light peers
/// (`ConnectionCaps`). Each such refusal counts on
/// `liberty.admission.refused` by the cap that closed it.
/// Accept errors about one connection are skipped; others (out of
/// file descriptors) are logged and retried after [`ACCEPT_BACKOFF`].
async fn accept(
    listener: &TcpListener,
    permits: &Arc<Semaphore>,
    caps: &ConnectionCaps,
    refusals: &dyn Recorder,
) -> io::Result<(TcpStream, IpAddr, (OwnedSemaphorePermit, ConnectionSlot))> {
    let permit = Arc::clone(permits)
        .acquire_owned()
        .await
        .map_err(io::Error::other)?;
    loop {
        match listener.accept().await {
            Ok((stream, address)) => {
                let address = address.ip();
                match caps.admit(address) {
                    Ok(slot) => return Ok((stream, address, (permit, slot))),
                    Err(Refused::PeerFull(peer)) => {
                        record_refusal(refusals, GateKind::PeerConnections);
                        tracing::debug!(
                            ?peer,
                            "connection closed: its address holds its connection cap"
                        );
                    }
                    Err(Refused::NetworkFull(network)) => {
                        record_refusal(refusals, GateKind::NetworkConnections);
                        tracing::debug!(
                            ?network,
                            "connection closed: its network (IPv6 /48, IPv4 /24) holds its \
                             connection cap (max_connections_per_network)"
                        );
                    }
                    Err(Refused::ReservedForLightPeers(peer)) => {
                        record_refusal(refusals, GateKind::LightPeerReserve);
                        tracing::debug!(
                            ?peer,
                            "connection closed: only the light peers' reserve is left and this \
                             address already holds connections"
                        );
                    }
                    Err(Refused::ProxiesFull) => {
                        record_refusal(refusals, GateKind::ProxyConnections);
                        tracing::debug!(
                            %address,
                            "connection closed: the trusted proxies hold their connection cap \
                             (max_connections minus direct_connection_reserve)"
                        );
                    }
                }
            }
            Err(error) if is_connection_error(&error) => {
                tracing::debug!(%error, "a connection failed while being accepted");
            }
            Err(error) => {
                tracing::error!(%error, "accept failed; retrying in {ACCEPT_BACKOFF:?}");
                tokio::time::sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

/// Whether `error` concerns only the connection being accepted.
fn is_connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}
