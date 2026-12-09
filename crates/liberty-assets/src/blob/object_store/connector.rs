//! [`HyperConnector`]: the S3 client's HTTP transport, over the workspace's
//! one HTTP client stack (`hyper-util` legacy client + `hyper-rustls` with
//! ring), instead of `object_store`'s own `reqwest` + aws-lc
//! to keep TLS on ring. It reads only its
//! [`S3ClientPolicy`].
//!
//! Deadlines (from [`liberty_core::BlobTransportLimits`]): connecting,
//! sending a request and receiving its head (stretched by the body's size
//! at the minimum upload rate), and the silence between two response-body
//! frames, so a stalled store fails a request instead of holding it. A
//! multi-gigabyte download that keeps flowing has no overall deadline.
//!
//! Failures come back as `HttpError`s whose kind tells `object_store`
//! whether to retry and tells [`super::errors`] that the store was
//! unavailable.

use std::error::Error as StdError;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use ::object_store::ClientOptions;
use ::object_store::client::{
    HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpRequestBody,
    HttpResponse, HttpResponseBody, HttpService,
};
use futures_util::{Stream, StreamExt as _};
use http::Uri;
use http_body_util::{BodyStream, StreamBody};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector as TcpConnector;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::rt::TokioExecutor;
use tower::Service;

use super::policy::{S3ClientPolicy, Schemes};

/// Builds [`HttpClient`]s for `AmazonS3Builder::with_http_connector`.
#[derive(Debug, Clone)]
pub(in crate::blob) struct HyperConnector {
    policy: Arc<S3ClientPolicy>,
}

impl HyperConnector {
    pub(in crate::blob) fn new(policy: S3ClientPolicy) -> Self {
        Self {
            policy: Arc::new(policy),
        }
    }
}

impl HttpConnector for HyperConnector {
    /// `options` are `object_store`'s own client settings: the S3 URL
    /// parser passes none to the builder, so they hold defaults, and the
    /// policy is the one source of what they would say.
    fn connect(&self, _options: &ClientOptions) -> ::object_store::Result<HttpClient> {
        let limits = self.policy.limits;
        let mut tcp = TcpConnector::new();
        tcp.enforce_http(false);
        tcp.set_connect_timeout(Some(limits.connect_timeout));
        tcp.set_keepalive(Some(limits.tcp_keepalive));
        let transport = match &self.policy.proxy {
            None => Transport::Direct(tcp),
            Some(proxy) => Transport::Tunnel(Tunnel::new(proxy.clone(), tcp)),
        };
        let tls = HttpsConnectorBuilder::new().with_tls_config((*self.policy.tls).clone());
        let tls = match self.policy.schemes {
            Schemes::HttpsOnly => tls.https_only(),
            Schemes::AllowHttp => tls.https_or_http(),
        };
        let connector = tls.enable_http1().enable_http2().wrap_connector(transport);
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(limits.pool_idle_timeout)
            .build(connector);
        Ok(HttpClient::new(HyperService {
            client,
            policy: Arc::clone(&self.policy),
        }))
    }
}

/// A TCP connection, direct or through the configured proxy's tunnel.
#[derive(Debug, Clone)]
enum Transport {
    Direct(TcpConnector),
    Tunnel(Tunnel<TcpConnector>),
}

type Connection = <TcpConnector as Service<Uri>>::Response;
type BoxError = Box<dyn StdError + Send + Sync>;

impl Service<Uri> for Transport {
    type Response = Connection;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Connection, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        match self {
            Self::Direct(tcp) => tcp.poll_ready(cx).map_err(Into::into),
            Self::Tunnel(tunnel) => tunnel.poll_ready(cx).map_err(Into::into),
        }
    }

    fn call(&mut self, destination: Uri) -> Self::Future {
        match self {
            Self::Direct(tcp) => {
                let connecting = tcp.call(destination);
                Box::pin(async move { connecting.await.map_err(Into::into) })
            }
            Self::Tunnel(tunnel) => {
                let connecting = tunnel.call(destination);
                Box::pin(async move { connecting.await.map_err(Into::into) })
            }
        }
    }
}

/// One pooled client, shared by every request of one store.
#[derive(Debug)]
struct HyperService {
    client: Client<HttpsConnector<Transport>, HttpRequestBody>,
    policy: Arc<S3ClientPolicy>,
}

impl HttpService for HyperService {
    // `object_store` declares the trait with `#[async_trait]`; this is its
    // expansion, written out so the crate needs no `async-trait`. The
    // response body is [`idle_bounded`].
    fn call<'life0, 'async_trait>(
        &'life0 self,
        request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let deadline = self
                .policy
                .response_deadline(request.body().content_length());
            let response = tokio::time::timeout(deadline, self.client.request(request))
                .await
                .map_err(|elapsed| HttpError::new(HttpErrorKind::Timeout, elapsed))?
                .map_err(|error| HttpError::new(request_kind(&error), error))?;
            let (parts, body) = response.into_parts();
            let frames = idle_bounded(BodyStream::new(body), self.policy.limits.read_idle_timeout);
            let body = HttpResponseBody::new(StreamBody::new(frames));
            Ok(HttpResponse::from_parts(parts, body))
        })
    }
}

/// A response body's `frames`, failing with a timeout when none arrives
/// for `idle`, and ending after the first error. Once ended it stays
/// ended: `object_store` polls a body again after its end (its
/// `collect_bytes` reads a second chunk to skip a copy), so an empty
/// response would otherwise poll a finished `unfold`, which panics, and a
/// store's empty 200 would crash the task. Generic over the frame type:
/// hyper's body and `http-body`'s `Frame` are crates this one does not
/// name.
fn idle_bounded<S, T, E>(
    frames: S,
    idle: Duration,
) -> impl Stream<Item = Result<T, HttpError>> + Send + Sync + 'static
where
    S: Stream<Item = Result<T, E>> + Send + Sync + Unpin + 'static,
    T: Send + Sync + 'static,
    E: StdError + Send + Sync + 'static,
{
    futures_util::stream::unfold(Some(frames), move |state| async move {
        let mut frames = state?;
        Some(match tokio::time::timeout(idle, frames.next()).await {
            Ok(None) => return None,
            Ok(Some(Ok(frame))) => (Ok(frame), Some(frames)),
            Ok(Some(Err(error))) => (Err(HttpError::new(HttpErrorKind::Interrupted, error)), None),
            Err(elapsed) => (Err(HttpError::new(HttpErrorKind::Timeout, elapsed)), None),
        })
    })
    .fuse()
}

/// How a request that got no response failed: connecting (retried), or on
/// an open connection (retried as a request error).
fn request_kind(error: &hyper_util::client::legacy::Error) -> HttpErrorKind {
    if error.is_connect() {
        HttpErrorKind::Connect
    } else {
        HttpErrorKind::Request
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use http_body_util::{BodyStream, Empty, Full, StreamBody};
    use object_store::client::HttpResponseBody;

    use super::*;

    const IDLE: Duration = liberty_core::Limits::DEFAULT.assets.blob.read_idle_timeout;

    /// `object_store` collects a body by polling it once more after the
    /// end (`collect_bytes`): an empty 200 must collect, not panic.
    #[tokio::test]
    async fn an_empty_body_collects_to_no_bytes() {
        let frames = idle_bounded(BodyStream::new(Empty::<Bytes>::new()), IDLE);
        let body = HttpResponseBody::new(StreamBody::new(frames));
        let bytes = body.bytes().await.expect("an empty body");
        assert!(bytes.is_empty());
    }

    #[tokio::test]
    async fn a_body_may_be_polled_again_after_its_end() {
        let mut frames = Box::pin(idle_bounded(
            BodyStream::new(Full::new(Bytes::from_static(b"ab"))),
            IDLE,
        ));
        assert!(matches!(frames.next().await, Some(Ok(_))));
        assert!(frames.next().await.is_none());
        assert!(frames.next().await.is_none(), "ended streams stay ended");
    }

    #[tokio::test]
    async fn a_body_ends_after_its_first_error_and_stays_ended() {
        let failing = futures_util::stream::iter([
            Err(std::io::Error::other("reset")),
            Ok(Bytes::from_static(b"never read")),
        ]);
        let mut frames = Box::pin(idle_bounded(failing, IDLE));
        assert!(matches!(frames.next().await, Some(Err(_))));
        assert!(frames.next().await.is_none());
        assert!(frames.next().await.is_none(), "ended streams stay ended");
    }
}
