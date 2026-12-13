//! What the connection tests share: a server with given limits, a raw
//! TCP connection to it, and reading until the server closes it.

use std::io::ErrorKind;
use std::time::Duration;

use http::StatusCode;
use liberty_api::TrustedProxies;
use liberty_core::HttpLimits;
use liberty_testkit::{TestServer, offline_builder, spawn_server};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

/// The limit under test.
pub(super) const SHORT: Duration = Duration::from_millis(300);

/// How long a test waits for the server before failing.
pub(super) const WAIT: Duration = Duration::from_secs(5);

pub(super) async fn server(limits: &HttpLimits) -> TestServer {
    behind(limits, TrustedProxies::default()).await
}

/// A server with `limits` that believes the `X-Forwarded-For` of `proxies`.
pub(super) async fn behind(limits: &HttpLimits, proxies: TrustedProxies) -> TestServer {
    let state = offline_builder()
        .limits(*limits)
        .trusted_proxies(proxies)
        .build()
        .unwrap();
    spawn_server(state).await
}

pub(super) async fn connect(server: &TestServer) -> TcpStream {
    let addr = server.base_url.trim_start_matches("http://");
    TcpStream::connect(addr).await.unwrap()
}

/// Everything the server sends until it closes the connection; panics
/// when it is still open after [`WAIT`].
pub(super) async fn read_until_closed(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let read = tokio::time::timeout(WAIT, stream.read_to_end(&mut bytes)).await;
    match read.expect("the server closes the connection") {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        Err(error) => panic!("reading from the server: {error}"),
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The status of the first response head on `stream`.
pub(super) async fn read_status(stream: &mut TcpStream) -> StatusCode {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let read = tokio::time::timeout(WAIT, stream.read(&mut byte)).await;
        assert_eq!(
            read.expect("a response head").unwrap(),
            1,
            "closed mid-head"
        );
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let code = head.split(' ').nth(1).unwrap_or_else(|| panic!("{head}"));
    StatusCode::from_bytes(code.as_bytes()).unwrap()
}
