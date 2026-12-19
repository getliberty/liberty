//! End-to-end tests of the interception harness: a real proxy between a TLS client that
//! trusts the test CA and a plain-HTTP upstream on an ephemeral port.

use std::{convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};

use axum::{Router, body::Body, extract::Request as AxumRequest, routing::get};
use camino::{Utf8Path, Utf8PathBuf};
use futures_util::{SinkExt, StreamExt, stream};
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    header::{CONTENT_TYPE, HOST},
};
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::{CertificateDer, ServerName, pem::PemObject};
use tempfile::TempDir;
use tokio::{net::TcpListener, net::TcpStream, sync::Notify, time::timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::tungstenite::Message;
use xtask::intercept::{self, E2eSession, ProxyConfig, ProxyHandle, TestCa};

/// A project host the proxy serves.
pub(super) fn project_host() -> String {
    format!("e2eproj1.{}", intercept::INTERCEPT_SUFFIXES[0])
}
pub(super) const PATIENCE: Duration = Duration::from_secs(10);

pub(super) struct Intercept {
    dir: TempDir,
    ca: TestCa,
    pub(super) proxy: ProxyHandle,
}

impl Intercept {
    pub(super) async fn to(upstream: SocketAddr) -> Self {
        Self::with_preview(upstream, None).await
    }

    pub(super) async fn with_preview(upstream: SocketAddr, preview: Option<Utf8PathBuf>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let ca = intercept::load_or_create_ca(root).unwrap();
        let cfg = ProxyConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            upstream: format!("http://{upstream}"),
            log_path: root.join("access.log"),
            preview_dir: preview,
        };
        let proxy = intercept::start_proxy(&ca, cfg).await.unwrap();
        Self { dir, ca, proxy }
    }

    /// Opens a TLS connection to the proxy as if `host` resolved to it,
    /// offering no ALPN protocol.
    pub(super) async fn connect(&self, host: &str) -> std::io::Result<TlsStream<TcpStream>> {
        self.connect_offering(host, &[]).await
    }

    /// [`Intercept::connect`], offering the ALPN protocols `alpn`.
    pub(super) async fn connect_offering(
        &self,
        host: &str,
        alpn: &[&[u8]],
    ) -> std::io::Result<TlsStream<TcpStream>> {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(self.ca.cert_pem.as_bytes()).unwrap())
            .unwrap();
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
        let tcp = TcpStream::connect(self.proxy.addr).await?;
        let name = ServerName::try_from(host.to_owned()).unwrap();
        TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
    }

    async fn send(&self, request: Request<Full<Bytes>>) -> Response<Incoming> {
        let tls = self.connect(&project_host()).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        sender.send_request(request).await.unwrap()
    }
}

pub(super) async fn serve(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

pub(super) async fn echo(request: AxumRequest) -> String {
    let host = request.headers()[HOST].to_str().unwrap().to_owned();
    let uri = request.uri().to_string();
    let body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap();
    format!("{host} {uri} {}", String::from_utf8_lossy(&body))
}

#[tokio::test]
async fn forwards_request_with_original_host() {
    let harness = Intercept::to(serve(Router::new().fallback(echo)).await).await;
    let request = Request::post("/v1/x?y=1")
        .header(HOST, project_host())
        .body(Full::new(Bytes::from_static(b"payload")))
        .unwrap();

    let response = harness.send(request).await;

    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, format!("{} /v1/x?y=1 payload", project_host()));
}

#[tokio::test]
async fn streams_sse_incrementally() {
    let release = Arc::new(Notify::new());
    let upstream_release = Arc::clone(&release);
    let app = Router::new().route(
        "/v1/listen",
        get(move || {
            let release = Arc::clone(&upstream_release);
            async move {
                let events = stream::unfold(0, move |step| {
                    let release = Arc::clone(&release);
                    async move {
                        match step {
                            0 => Some((Ok::<_, Infallible>("data: first\n\n"), 1)),
                            1 => {
                                release.notified().await;
                                Some((Ok("data: second\n\n"), 2))
                            }
                            _ => None,
                        }
                    }
                });
                (
                    [(CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(events),
                )
            }
        }),
    );
    let harness = Intercept::to(serve(app).await).await;
    let request = Request::get("/v1/listen")
        .header(HOST, project_host())
        .body(Full::default())
        .unwrap();

    let mut body = harness.send(request).await.into_body();

    let first = timeout(PATIENCE, body.frame())
        .await
        .expect("the first event arrives while upstream is still streaming")
        .unwrap()
        .unwrap();
    assert_eq!(first.into_data().unwrap(), "data: first\n\n");
    release.notify_one();
    let rest = timeout(PATIENCE, body.collect()).await.unwrap().unwrap();
    assert_eq!(rest.to_bytes(), "data: second\n\n");
}

#[tokio::test]
async fn proxies_websocket_upgrade() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
        while let Some(Ok(message)) = socket.next().await {
            if message.is_text() {
                socket.send(message).await.unwrap();
            }
        }
    });
    let harness = Intercept::to(upstream).await;
    let tls = harness.connect(&project_host()).await.unwrap();

    let (mut socket, response) =
        tokio_tungstenite::client_async(format!("wss://{}/v1/socket", project_host()), tls)
            .await
            .unwrap();
    socket.send(Message::text("ping")).await.unwrap();
    let echoed = timeout(PATIENCE, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    assert_eq!(response.status(), 101);
    assert_eq!(echoed, Message::text("ping"));
}

#[tokio::test]
async fn unknown_sni_is_refused_and_recorded() {
    let harness = Intercept::to(serve(Router::new().fallback(echo)).await).await;

    let handshake = harness.connect("example.org").await;

    assert!(
        handshake.is_err(),
        "the handshake for example.org must fail"
    );
    assert!(
        harness
            .proxy
            .refused_hosts
            .lock()
            .unwrap()
            .contains("example.org")
    );
    let log = std::fs::read_to_string(harness.dir.path().join("access.log")).unwrap();
    assert!(log.contains("example.org"), "log: {log}");
}

#[tokio::test]
async fn non_served_sanity_host_is_refused_and_recorded() {
    let harness = Intercept::to(serve(Router::new().fallback(echo)).await).await;
    let host = "design-system-static.sanity.io";
    assert!(intercept::refused(host));

    let handshake = harness.connect(host).await;

    assert!(handshake.is_err(), "the handshake for {host} must fail");
    assert!(harness.proxy.refused_hosts.lock().unwrap().contains(host));
}

#[test]
fn ca_is_stable_across_loads() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();

    let first = intercept::load_or_create_ca(root).unwrap();
    let second = intercept::load_or_create_ca(root).unwrap();

    assert_eq!(first.spki_sha256_b64, second.spki_sha256_b64);
    assert_eq!(first.cert_pem, second.cert_pem);
}

#[test]
fn overlay_contains_resolver_rules_and_spki() {
    let dir = tempfile::tempdir().unwrap();
    let e2e = Utf8Path::from_path(dir.path()).unwrap();
    let ca = TestCa {
        cert_pem: String::new(),
        key_pem: String::new(),
        spki_sha256_b64: "c3BraS1zaGEyNTYtb2YtdGhlLWJyaWRnZS1jYQ==".into(),
    };

    let path = intercept::write_playwright_overlay(e2e, &ca, E2eSession::Run { proxy_port: 8443 })
        .unwrap();

    // One overlay per checkout: the upstream checkout under `vendor/` is
    // shared, and another checkout's listing must not rewrite this one's.
    assert_eq!(
        path,
        e2e.join(E2eSession::Run { proxy_port: 8443 }.overlay_file().unwrap())
    );
    let name = path.file_name().unwrap();
    assert!(
        name.starts_with("playwright.liberty.") && name.ends_with(".config.ts"),
        "{name}"
    );
    assert_ne!(name, "playwright.liberty.config.ts");
    let overlay = std::fs::read_to_string(&path).unwrap();
    // Machine paths under the checkout's artifacts directory, made portable.
    let artifacts = intercept::e2e_artifacts_dir().unwrap();
    insta::with_settings!({ snapshot_path => "../snapshots" }, {
        insta::assert_snapshot!(overlay.replace(
        artifacts.as_str(),
        "<target>/verify/artifacts/studio-e2e"
    ));
    });
}

#[test]
fn dns_shim_maps_only_intercepted_suffixes() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();

    let path = intercept::write_dns_shim(root).unwrap();

    assert_eq!(path, root.join("dns-shim.mjs"));
    insta::with_settings!({ snapshot_path => "../snapshots" }, {
        insta::assert_snapshot!(std::fs::read_to_string(&path).unwrap());
    });
}
