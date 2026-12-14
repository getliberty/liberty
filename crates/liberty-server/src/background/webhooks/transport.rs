//! One delivery attempt over the network ([`Transport::send`]): the URL's
//! host resolved and judged by the [`NetworkPolicy`] now, for this attempt
//! (`webhook::allowed_addresses`), and the connection made only to the
//! addresses judged: a [`PinnedResolver`] hands the HTTP connector exactly
//! those, so a DNS answer that changes between the check and the connect
//! (rebinding) is never used. A fresh connection per attempt (no pool), no
//! redirect followed (hyper's client follows none), the whole attempt
//! (resolve, connect, TLS, request, response head and the body snippet)
//! under one timeout, and at most `response_body_bytes` of the body read.
//!
//! **Security (human review):** the SSRF guard at send time, TLS roots.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use http::Request;
use http_body_util::BodyExt;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::connect::dns::Name;
use hyper_util::rt::TokioExecutor;
use liberty_manage::webhook::{
    DeliveryRequest, HostResolver, HttpMethod, NetworkPolicy, Outcome, Response, TargetUrl,
    TransportFailure, Unreachable, allowed_addresses,
};
use rustls::ClientConfig;
use tokio::time::error::Elapsed;

/// Sends attempts. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Transport {
    resolver: Arc<dyn HostResolver>,
    tls: Arc<ClientConfig>,
    timeout: Duration,
    body_bytes: usize,
}

/// What one attempt sends.
pub(crate) struct Attempt<'a> {
    pub(crate) url: &'a TargetUrl,
    pub(crate) method: HttpMethod,
    pub(crate) request: DeliveryRequest,
    pub(crate) policy: &'a NetworkPolicy,
}

impl Transport {
    pub(crate) fn new(
        resolver: Arc<dyn HostResolver>,
        tls: Arc<ClientConfig>,
        timeout: Duration,
        body_bytes: usize,
    ) -> Self {
        Self {
            resolver,
            tls,
            timeout,
            body_bytes,
        }
    }

    /// Sends `attempt` and reads how it ended. Never fails: every way an
    /// attempt can end is an [`Outcome`].
    pub(crate) async fn send(&self, attempt: Attempt<'_>) -> Outcome {
        // Running out of time is an outcome of its own: `Elapsed` carries
        // nothing more than that.
        let ended = tokio::time::timeout(self.timeout, self.exchange(attempt))
            .await
            .map_err(|Elapsed { .. }| TransportFailure::Timeout)
            .and_then(std::convert::identity);
        match ended {
            Ok(response) => Outcome::Answered(response),
            Err(failure) => Outcome::Failed(failure),
        }
    }

    async fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, TransportFailure> {
        let addresses = allowed_addresses(attempt.url, attempt.policy, self.resolver.as_ref())
            .await
            .map_err(|unreachable| match unreachable {
                Unreachable::NotAllowed(class) => TransportFailure::Refused(class),
                Unreachable::NotResolvable { why, .. } => {
                    TransportFailure::Unresolvable(why.to_string())
                }
            })?;
        let client = self.client(addresses);
        let mut request = Request::builder()
            .method(http::Method::from(attempt.method))
            .uri(attempt.url.as_url().as_str())
            .body(Body::from(attempt.request.body))
            .map_err(|error| TransportFailure::Protocol(error.to_string()))?;
        *request.headers_mut() = attempt.request.headers;
        let response = client
            .request(request)
            .await
            .map_err(|error| classify(&error))?;
        let status = response.status().as_u16();
        let body = self.snippet(response.into_body()).await?;
        Ok(Response { status, body })
    }

    /// A client that connects only to `addresses` (a fresh connection,
    /// never pooled).
    fn client(&self, addresses: Vec<IpAddr>) -> PinnedClient {
        pinned_client(addresses, &self.tls, false)
    }

    /// The first `body_bytes` of `body`; the rest is never read.
    async fn snippet(&self, mut body: hyper::body::Incoming) -> Result<Vec<u8>, TransportFailure> {
        let mut read = Vec::new();
        while read.len() < self.body_bytes {
            let Some(frame) = body.frame().await else {
                break;
            };
            let frame = frame.map_err(|error| TransportFailure::Protocol(error.to_string()))?;
            // A trailers frame carries no body bytes: nothing to keep.
            if let Some(data) = frame.data_ref() {
                let room = self.body_bytes - read.len();
                read.extend_from_slice(&data[..data.len().min(room)]);
            }
        }
        Ok(read)
    }
}

/// A client whose connections go only to one attempt's checked addresses.
pub(crate) type PinnedClient = Client<HttpsConnector<HttpConnector<PinnedResolver>>, Body>;

/// Builds a fresh, non-pooled HTTP(S) client pinned to `addresses` (zero
/// redirects, single attempt). Used by webhook delivery and live shadow mirror.
pub(crate) fn pinned_client(
    addresses: Vec<IpAddr>,
    tls: &ClientConfig,
    https_only: bool,
) -> PinnedClient {
    let mut http = HttpConnector::new_with_resolver(PinnedResolver(Arc::from(addresses)));
    http.enforce_http(false);
    let builder = HttpsConnectorBuilder::new().with_tls_config(ClientConfig::clone(tls));
    let connector = if https_only {
        builder.https_only().enable_http1().wrap_connector(http)
    } else {
        builder.https_or_http().enable_http1().wrap_connector(http)
    };
    Client::builder(TokioExecutor::new())
        .pool_max_idle_per_host(0)
        .retry_canceled_requests(false)
        .build(connector)
}

/// A connect, TLS or exchange failure, by where it happened: a TLS
/// failure carries a `rustls::Error` among its sources.
fn classify(error: &hyper_util::client::legacy::Error) -> TransportFailure {
    let mut text = error.to_string();
    let mut tls = false;
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        tls |= is_tls(cause);
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    match (error.is_connect(), tls) {
        (_, true) => TransportFailure::Tls(text),
        (true, false) => TransportFailure::Connect(text),
        (false, false) => TransportFailure::Protocol(text),
    }
}

/// Whether `cause` is a TLS failure: a `rustls::Error`, or an I/O error
/// wrapping one (how `tokio-rustls` reports a failed handshake; an I/O
/// error's `source` skips the error it wraps).
fn is_tls(cause: &(dyn std::error::Error + 'static)) -> bool {
    cause.is::<rustls::Error>()
        || cause
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<rustls::Error>)
}

/// Resolves every name to the addresses checked for this attempt.
#[derive(Clone)]
pub(crate) struct PinnedResolver(Arc<[IpAddr]>);

impl tower::Service<Name> for PinnedResolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::convert::Infallible;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _: Name) -> Self::Future {
        // Port 0: the connector puts the URL's port in.
        let addresses: Vec<SocketAddr> = self.0.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
        std::future::ready(Ok(addresses.into_iter()))
    }
}
