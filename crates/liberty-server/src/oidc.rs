//! HTTPS transport for the Studio provider's token endpoint.
//!
//! The provider owns concurrency and the deadline through the last body byte.
//! Human review required for transport policy and secret handling.

use axum::body::{Body, to_bytes};
use http::{Request, Response, header::AUTHORIZATION};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use liberty_auth::OidcError;
use rustls::{ClientConfig, RootCertStore, crypto::ring};

/// A TLS client configuration trusting the public web PKI (the Mozilla
/// roots `webpki-roots` carries): the token endpoint's, and webhook
/// deliveries'.
pub(crate) fn public_tls() -> Result<ClientConfig, rustls::Error> {
    Ok(
        ClientConfig::builder_with_provider(ring::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            })
            .with_no_client_auth(),
    )
}

/// One client per configured provider. Each exchange uses a fresh connection.
#[derive(Clone)]
pub(crate) struct TokenClient {
    client: Client<HttpsConnector<HttpConnector>, Body>,
    max_response_bytes: usize,
}

impl TokenClient {
    pub(crate) fn new(max_response_bytes: usize) -> Result<Self, rustls::Error> {
        Ok(Self::with_tls(public_tls()?, max_response_bytes))
    }

    fn with_tls(config: ClientConfig, max_response_bytes: usize) -> Self {
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(config)
            .https_only()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(0)
            .retry_canceled_requests(false)
            .build(connector);
        Self {
            client,
            max_response_bytes,
        }
    }

    /// The one-use code and client credentials must never be logged or replayed.
    pub(crate) async fn send(
        self,
        mut request: Request<Vec<u8>>,
    ) -> Result<Response<Vec<u8>>, OidcError> {
        if let Some(value) = request.headers_mut().get_mut(AUTHORIZATION) {
            value.set_sensitive(true);
        }
        // The upstream error chain can contain provider data. Expose a
        // typed transport failure without logging the request or response.
        let Ok(response) = self.client.request(request.map(Body::from)).await else {
            return Err(OidcError::Unavailable);
        };
        if response.status().is_redirection() {
            return Err(OidcError::Unavailable);
        }
        // Preserve OAuth errors for the protocol layer under the same byte cap.
        let (parts, body) = response.into_parts();
        let Ok(bytes) = to_bytes(Body::new(body), self.max_response_bytes).await else {
            return Err(OidcError::Unavailable);
        };
        Ok(Response::from_parts(parts, bytes.into()))
    }
}

#[cfg(test)]
mod tests {
    use std::{convert::Infallible, net::SocketAddr};

    use axum::body::{Body, to_bytes};
    use http::{Request, Response, StatusCode};
    use hyper::{server::conn::http1, service::service_fn};
    use hyper_util::rt::TokioIo;
    use liberty_api::Transport;
    use liberty_auth::OidcError;
    use liberty_core::Limits;
    use liberty_testkit::TestTls;
    use tokio::{net::TcpListener, time::timeout};

    use super::TokenClient;

    const REPLY: &str = "reply";

    fn request(address: SocketAddr) -> Request<Vec<u8>> {
        Request::post(format!("https://{address}/token"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(b"code=local".to_vec())
            .unwrap()
    }

    async fn exchange(status: StatusCode, limit: usize) -> Result<Response<Vec<u8>>, OidcError> {
        let tls = TestTls::new(&["127.0.0.1"]);
        let Transport::Tls(acceptor) = tls.transport() else {
            unreachable!()
        };
        let mut config = tls.client_config();
        config.alpn_protocols.clear();
        let client = TokenClient::with_tls(config, limit);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(socket).await.unwrap();
            let service = service_fn(|request: Request<hyper::body::Incoming>| async move {
                assert_eq!(request.method(), http::Method::POST);
                assert_eq!(request.uri(), "/token");
                assert_eq!(
                    request.headers()["content-type"],
                    "application/x-www-form-urlencoded"
                );
                let payload = to_bytes(Body::new(request.into_body()), 64).await.unwrap();
                assert_eq!(payload, "code=local");
                let mut reply = Response::builder().status(status);
                if status.is_redirection() {
                    reply = reply.header("location", format!("https://{address}/other"));
                }
                // A stream forces chunked framing, without a Content-Length hint.
                let body = Body::from_stream(Body::from(REPLY).into_data_stream());
                Ok::<_, Infallible>(reply.body(body).unwrap())
            });
            http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), service)
                .await
                .unwrap();
        };
        // One request only. A second connection to this listener cannot complete.
        timeout(Limits::DEFAULT.auth.oidc_timeout, async {
            tokio::join!(server, client.send(request(address))).1
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn bounded_https_preserves_oauth_replies_and_refuses_redirects() {
        for status in [StatusCode::OK, StatusCode::BAD_REQUEST] {
            let reply = exchange(status, REPLY.len()).await.unwrap();
            assert_eq!(reply.status(), status);
            assert_eq!(reply.headers()["transfer-encoding"], "chunked");
            assert_eq!(reply.body(), REPLY.as_bytes());
            assert_eq!(
                exchange(status, REPLY.len() - 1).await.unwrap_err(),
                OidcError::Unavailable
            );
        }
        assert_eq!(
            exchange(StatusCode::TEMPORARY_REDIRECT, REPLY.len())
                .await
                .unwrap_err(),
            OidcError::Unavailable
        );
    }

    #[tokio::test]
    async fn production_client_requires_https_and_a_trusted_certificate() {
        let tls = TestTls::new(&["127.0.0.1"]);
        let Transport::Tls(acceptor) = tls.transport() else {
            unreachable!()
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = TokenClient::new(Limits::DEFAULT.auth.oidc_response_bytes).unwrap();
        let plain = Request::post(format!("http://{address}/token"))
            .body(vec![])
            .unwrap();
        let bounded = timeout(
            Limits::DEFAULT.auth.oidc_timeout,
            client.clone().send(plain),
        );
        assert_eq!(bounded.await.unwrap().unwrap_err(), OidcError::Unavailable);
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            assert!(acceptor.accept(socket).await.is_err());
        };
        let error = timeout(Limits::DEFAULT.auth.oidc_timeout, async {
            tokio::join!(server, client.send(request(address)))
                .1
                .unwrap_err()
        })
        .await
        .unwrap();
        assert_eq!(error, OidcError::Unavailable);
    }
}
