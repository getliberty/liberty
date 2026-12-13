//! One client address holds at most `max_connections_per_peer`
//! connections (security audit 2026-12-05,
//! `sec/connection-cap-single-source`): past it, its new connections are
//! closed at once instead of filling `max_connections` and stopping the
//! accept loop for everyone. Behind a trusted reverse proxy the client
//! address is the forwarded one (`admission::peer::client`).

use http::StatusCode;
use liberty_api::TrustedProxies;
use liberty_core::HttpLimits;
use liberty_testkit::{TEST_LIMITS, TestServer};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::body_memory;
use super::support::{SHORT, WAIT, behind, connect, read_status, read_until_closed, server};

const HEALTH: &[u8] = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n";

#[tokio::test]
async fn an_address_past_its_cap_is_closed_and_the_server_keeps_accepting() {
    let server = server(&HttpLimits {
        max_connections: 10,
        max_connections_per_peer: 2,
        ..TEST_LIMITS
    })
    .await;
    let mut first = connect(&server).await;
    let mut second = connect(&server).await;
    for held in [&mut first, &mut second] {
        held.write_all(HEALTH).await.unwrap();
        assert_eq!(read_status(held).await, StatusCode::OK);
    }
    let mut third = connect(&server).await;
    // The server may close it before this write arrives.
    let written = third.write_all(HEALTH).await;
    let answer = read_until_closed(&mut third).await;
    assert!(
        answer.is_empty(),
        "served past the cap ({written:?}): {answer}"
    );
    drop(first);
    // The server learns of the close when its connection task reads EOF.
    tokio::time::sleep(SHORT).await;
    let mut fourth = connect(&server).await;
    fourth.write_all(HEALTH).await.unwrap();
    assert_eq!(read_status(&mut fourth).await, StatusCode::OK);
}

/// Behind a trusted reverse proxy (audit row `api/trusted-proxy-peer`)
/// every connection has the proxy's address: its connections take no
/// per-address permit, so the cap does not become the whole server's.
/// They share `max_connections` minus `direct_connection_reserve` instead:
/// past that, the proxy's next connection is closed at once (the reserve
/// stays for direct peers: `admission::peer::connections` tests).
#[tokio::test]
async fn a_trusted_proxy_passes_the_per_peer_cap_up_to_the_proxy_cap() {
    let limits = HttpLimits {
        max_connections: 10,
        max_connections_per_peer: 2,
        direct_connection_reserve: 7,
        ..TEST_LIMITS
    };
    let server = behind(&limits, loopback_proxy()).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let mut stream = connect(&server).await;
        stream.write_all(HEALTH).await.unwrap();
        assert_eq!(read_status(&mut stream).await, StatusCode::OK);
        held.push(stream);
    }
    let mut fourth = connect(&server).await;
    // The server may close it before this write arrives.
    let written = fourth.write_all(HEALTH).await;
    let answer = read_until_closed(&mut fourth).await;
    assert!(
        answer.is_empty(),
        "served past the proxy cap ({written:?}): {answer}"
    );
}

/// A trusted proxy's clients each get their own share of the request
/// text pool: one client holding its share mid-upload refuses its own next
/// body, not another client's.
#[tokio::test]
async fn clients_behind_a_trusted_proxy_have_their_own_text_shares() {
    let server = behind(&body_memory::LIMITS, loopback_proxy()).await;
    let one = "x-forwarded-for: 198.51.100.7\r\n";
    let _held = hold_text(&server, one).await;
    until_refused(&server, one).await;
    let other = "x-forwarded-for: 198.51.100.8\r\n";
    assert_eq!(post_text(&server, other).await, StatusCode::BAD_REQUEST);
}

/// Through a chain of trusted proxies only, each request's client is
/// where the chain began (the leftmost hop), with its own text share.
#[tokio::test]
async fn an_all_trusted_chains_clients_have_their_own_text_shares() {
    let proxies =
        TrustedProxies::new(["127.0.0.1", "10.0.0.0/8"].map(|entry| entry.parse().unwrap()));
    let server = behind(&body_memory::LIMITS, proxies).await;
    let one = "x-forwarded-for: 10.1.1.1, 10.9.9.9\r\n";
    let _held = hold_text(&server, one).await;
    until_refused(&server, one).await;
    let other = "x-forwarded-for: 10.2.2.2, 10.9.9.9\r\n";
    assert_eq!(post_text(&server, other).await, StatusCode::BAD_REQUEST);
}

/// Without a trusted proxy, `X-Forwarded-For` is the client's own text:
/// naming another address does not buy another share.
#[tokio::test]
async fn a_forwarding_header_from_an_untrusted_peer_is_ignored() {
    let server = behind(&body_memory::LIMITS, TrustedProxies::default()).await;
    let _held = hold_text(&server, "x-forwarded-for: 198.51.100.7\r\n").await;
    until_refused(&server, "x-forwarded-for: 198.51.100.8\r\n").await;
}

/// Loopback, where the tests connect from, as the trusted proxy.
fn loopback_proxy() -> TrustedProxies {
    TrustedProxies::new(["127.0.0.1".parse().unwrap()])
}

/// The text one probe sends: with [`hold_text`]'s it is past one address's
/// share (1,000 bytes); alone it fits.
const TEXT: usize = 600;

/// A connection holding [`TEXT`] bytes of a body it never finishes, sent
/// with the header lines `extra`.
async fn hold_text(server: &TestServer, extra: &str) -> TcpStream {
    let body = body_memory::zeros_body(TEXT);
    let mut held = connect(server).await;
    let head = body_memory::forwarded_post_head(body.len() + 100, extra);
    held.write_all(head.as_bytes()).await.unwrap();
    held.write_all(body.as_bytes()).await.unwrap();
    held
}

/// The status of a whole [`TEXT`]-byte body sent with `extra`: 400 (its
/// unclosed JSON) when admitted, 503 when its share is held.
async fn post_text(server: &TestServer, extra: &str) -> StatusCode {
    let body = body_memory::zeros_body(TEXT);
    let mut stream = connect(server).await;
    let head = body_memory::forwarded_post_head(body.len(), extra);
    stream.write_all(head.as_bytes()).await.unwrap();
    // The server may answer before the whole body is written; the status
    // read next is what this checks.
    let written = stream.write_all(body.as_bytes()).await;
    let status = read_status(&mut stream).await;
    assert!(
        written.is_ok() || status == StatusCode::SERVICE_UNAVAILABLE,
        "{written:?} before {status}"
    );
    status
}

/// Waits until a body sent with `extra` is refused: the held text has been
/// read and charged (the server gives no other sign of that), within
/// [`WAIT`]. Admitted probes release their text when they are answered.
async fn until_refused(server: &TestServer, extra: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match post_text(server, extra).await {
            StatusCode::SERVICE_UNAVAILABLE => return,
            StatusCode::BAD_REQUEST if tokio::time::Instant::now() < deadline => {}
            status => panic!("never refused (last: {status}): the shares are not shared"),
        }
    }
}
