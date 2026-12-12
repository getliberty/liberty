//! [`Connector`]: serves one accepted connection, whatever its
//! [`Transport`]: over TLS the handshake comes first, then both transports
//! take the same path (the preface deadline, the stall watch, the
//! connection builder and [`drive`]), so every connection limit applies to
//! TLS connections unchanged.
//!
//! The TLS handshake has `header_read_timeout`, so a slow or silent client
//! cannot hold its connection permit; the preface deadline then starts
//! afresh, so a TLS client has at most twice `header_read_timeout` from
//! accept to its first request bytes (two bounded steps, kept separate so
//! each says which one timed out). A failed handshake is the client's (a
//! wrong name, an untrusted certificate, a port probe): logged at debug,
//! and summed up at warn ([`HandshakeFailures`]).

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use hyper::body::Incoming;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::{Builder, UpgradeableConnection};
use liberty_core::HttpLimits;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tower::ServiceExt as _;

use super::activity::Activity;
use super::connection::{Timeouts, drive};
use super::handshake::HandshakeFailures;
use super::preface::PrefaceDeadline;
use super::stall::WriteWatch;
use super::transport::{ConnectionScheme, Transport};
use crate::admission::peer::{ClientAddress, TrustedProxies};

/// What every connection of one server shares.
#[derive(Clone)]
pub(super) struct Connector {
    pub(super) builder: Builder<TokioExecutor>,
    pub(super) app: Router,
    pub(super) transport: Transport,
    pub(super) limits: HttpLimits,
    pub(super) timeouts: Timeouts,
    pub(super) handshake_failures: Arc<HandshakeFailures>,
    /// Whose `X-Forwarded-For` names a request's client.
    pub(super) trusted_proxies: Arc<TrustedProxies>,
}

impl Connector {
    /// Serves `stream` from `peer` until it closes; `closing` turns true
    /// when the server shuts down.
    pub(super) async fn serve(
        self,
        stream: TcpStream,
        peer: IpAddr,
        closing: watch::Receiver<bool>,
    ) {
        match &self.transport {
            Transport::Plain => self.serve_io(stream, peer, closing).await,
            Transport::Tls(acceptor) => {
                let handshake = acceptor.accept(stream);
                match tokio::time::timeout(self.limits.header_read_timeout, handshake).await {
                    Ok(Ok(tls)) => self.serve_io(tls, peer, closing).await,
                    Ok(Err(error)) => self.handshake_failures.log(&error, &peer),
                    Err(elapsed) => self.handshake_failures.log(
                        &format_args!("not finished within header_read_timeout ({elapsed})"),
                        &peer,
                    ),
                }
            }
        }
    }

    /// Serves HTTP on `io` (a TCP or TLS stream).
    async fn serve_io<T>(&self, io: T, peer: IpAddr, closing: watch::Receiver<bool>)
    where
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let activity = Activity::new(self.limits.min_response_rate.enforced());
        let scheme = ConnectionScheme(self.transport.scheme());
        let client = Client {
            peer,
            trusted_proxies: Arc::clone(&self.trusted_proxies),
        };
        let service = connection_service(self.app.clone(), activity.clone(), client, scheme);
        let io = TokioIo::new(WriteWatch::new(
            PrefaceDeadline::new(io, self.limits.header_read_timeout),
            activity.stalls().clone(),
        ));
        let connection = self.builder.serve_connection_with_upgrades(io, service);
        drive(
            connection,
            UpgradeableConnection::graceful_shutdown,
            activity,
            self.timeouts,
            closing,
        )
        .await;
    }
}

/// The TCP peer of one connection and whose forwarding header it may
/// carry.
#[derive(Clone)]
struct Client {
    peer: IpAddr,
    trusted_proxies: Arc<TrustedProxies>,
}

impl Client {
    /// The client address of `request` (`admission::peer::client`).
    fn of<B>(&self, request: &hyper::Request<B>) -> ClientAddress {
        let client = self.trusted_proxies.client(self.peer, request.headers());
        if let ClientAddress::Malformed(proxy) = client {
            tracing::debug!(
                %proxy,
                "a trusted proxy's X-Forwarded-For has an entry that is no address; \
                 the request counts as the proxy's"
            );
        }
        client
    }
}

/// The service of one connection from `client`: each request carries its
/// client's [`Peer`](crate::admission::peer::Peer) and
/// [`ConnectionScheme`] and stays in progress until its response body
/// ends.
fn connection_service(
    app: Router,
    activity: Activity,
    client: Client,
    scheme: ConnectionScheme,
) -> impl Service<
    hyper::Request<Incoming>,
    Response = http::Response<Body>,
    Error = Infallible,
    Future: Send + 'static,
> + Clone
+ Send
+ 'static {
    service_fn(move |mut request: hyper::Request<Incoming>| {
        let address = client.of(&request);
        let scheme = scheme.for_request(address, request.headers());
        request.extensions_mut().insert(address.peer());
        request.extensions_mut().insert(scheme);
        let in_progress = activity.begin(request.version());
        let response = app.clone().oneshot(request.map(Body::new));
        async move { Ok::<_, Infallible>(in_progress.until_body_ends(response.await?)) }
    })
}
