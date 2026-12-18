//! The harness builds its state through the builder's rules and serves it
//! through the production connection loop.

use std::collections::BTreeMap;

use liberty_auth::NoTokens;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::*;

/// The HTTP/2 connection preface (RFC 9113 §3.4), then an empty SETTINGS
/// frame (length 0, type 4, no flags, stream 0).
const HELLO: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0";

/// SETTINGS identifiers (RFC 9113 §6.5.2).
const MAX_CONCURRENT_STREAMS: u16 = 0x3;
const MAX_HEADER_LIST_SIZE: u16 = 0x6;

/// The SETTINGS the server at `addr` announces first on an HTTP/2 (h2c,
/// prior knowledge) connection, by identifier.
async fn announced_settings(addr: SocketAddr) -> BTreeMap<u16, u32> {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(HELLO).await.unwrap();
    let mut head = [0_u8; 9];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(head[3], 4, "the server's first frame is SETTINGS: {head:?}");
    let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
    let mut payload = vec![0; len];
    stream.read_exact(&mut payload).await.unwrap();
    payload
        .as_chunks::<6>()
        .0
        .iter()
        .map(|&[i0, i1, v0, v1, v2, v3]| {
            (
                u16::from_be_bytes([i0, i1]),
                u32::from_be_bytes([v0, v1, v2, v3]),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_harness_serves_with_the_production_connection_limits() {
    let offline = DatabaseUrl::new("postgres://offline@127.0.0.1:1/offline".to_owned());
    let store = Store::connect_lazy(&store_config(offline)).unwrap();
    let state = app_state(
        store,
        Arc::new(NoTokens),
        None,
        HostConfig::default(),
        CorsPolicy::default(),
    )
    .await
    .unwrap();
    let listening = listen(state, liberty_api::Transport::Plain).await.unwrap();
    let settings = announced_settings(listening.addr).await;
    let http = Limits::DEFAULT.http;
    assert_eq!(
        settings.get(&MAX_CONCURRENT_STREAMS),
        Some(&http.http2_max_concurrent_streams)
    );
    assert_eq!(
        settings.get(&MAX_HEADER_LIST_SIZE),
        Some(&http.http2_max_header_list_bytes)
    );
    listening.shutdown.notify_one();
    listening.serving.await.unwrap().unwrap();
}
