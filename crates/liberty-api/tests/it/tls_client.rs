//! A client of the server's own TLS (`liberty_testkit::TestTls`): what the
//! tests of `connection::tls` and the dev login over TLS share.

use std::sync::Arc;

use http::Request;
use http_body_util::Empty;
use hyper::body::Bytes;
use hyper::client::conn::http2::SendRequest;
use hyper_util::rt::{TokioExecutor, TokioIo};
use liberty_testkit::{TestServer, TestTls, spawn_server_over};
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// The names the test certificate covers.
const NAMES: &[&str] = &["localhost", "p1.localhost"];

/// A server for `state` over TLS with a fresh certificate, and that
/// certificate (whose `client_config` trusts it).
pub(crate) async fn tls_server(state: liberty_api::AppState) -> (TestServer, TestTls) {
    let tls = TestTls::new(NAMES);
    (spawn_server_over(state, tls.transport()).await, tls)
}

/// A TLS connection to `server` for `host`, offering the ALPN protocols
/// `alpn`.
pub(crate) async fn connect(
    server: &TestServer,
    mut client: ClientConfig,
    host: &str,
    alpn: &[&[u8]],
) -> std::io::Result<TlsStream<TcpStream>> {
    client.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    let tcp = TcpStream::connect(server.addr()).await?;
    let name = ServerName::try_from(host.to_owned()).unwrap();
    TlsConnector::from(Arc::new(client))
        .connect(name, tcp)
        .await
}

/// An HTTP/2 connection to `server` for `host`, as a browser opens it
/// (the server's ALPN list, HTTP/2 first); panics unless the server chose
/// `h2`.
pub(crate) async fn h2(
    server: &TestServer,
    tls: &TestTls,
    host: &str,
) -> SendRequest<Empty<Bytes>> {
    let tcp = TcpStream::connect(server.addr()).await.unwrap();
    let name = ServerName::try_from(host.to_owned()).unwrap();
    let tls = TlsConnector::from(Arc::new(tls.client_config()))
        .connect(name, tcp)
        .await
        .unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let (sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
    tokio::spawn(connection);
    sender
}

/// `GET https://<authority><path>` with `headers`, for an HTTP/2 sender.
pub(crate) fn get(authority: &str, path: &str, headers: &[(&str, &str)]) -> Request<Empty<Bytes>> {
    let mut request = Request::get(format!("https://{authority}{path}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request.body(Empty::new()).unwrap()
}
