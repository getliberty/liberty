//! A connection a cap closes at accept counts on
//! `liberty.admission.refused`, by the cap that closed it
//! (`liberty.gate` = `peer_connections`, `network_connections` or
//! `proxy_connections`).

use std::sync::Arc;

use http::StatusCode;
use liberty_api::TrustedProxies;
use liberty_api::telemetry::{AttributeValue, Telemetry};
use liberty_core::telemetry::{AttributeKey, Counter};
use liberty_core::{HttpLimits, Limits};
use liberty_testkit::{
    CapturingRecorder, Instrument, TEST_LIMITS, TestServer, offline_builder, spawn_server,
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::support::{connect, read_status, read_until_closed};

const HEALTH: &[u8] = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n";

/// A recorded server with `limits` behind `proxies`.
async fn recorded(
    limits: &HttpLimits,
    proxies: TrustedProxies,
) -> (TestServer, Arc<CapturingRecorder>) {
    let recorder = Arc::new(CapturingRecorder::default());
    let state = offline_builder()
        .limits(*limits)
        .trusted_proxies(proxies)
        .telemetry(Telemetry::new(recorder.clone(), Limits::DEFAULT.telemetry))
        .build()
        .unwrap();
    (spawn_server(state).await, recorder)
}

/// Holds `served` answered connections, then opens one more and waits
/// until the server closes it.
async fn one_past_the_cap(server: &TestServer, served: usize) -> Vec<TcpStream> {
    let mut held = Vec::new();
    for _ in 0..served {
        let mut stream = connect(server).await;
        stream.write_all(HEALTH).await.unwrap();
        assert_eq!(read_status(&mut stream).await, StatusCode::OK);
        held.push(stream);
    }
    let mut refused = connect(server).await;
    // The server may close it before this write arrives.
    let written = refused.write_all(HEALTH).await;
    let answer = read_until_closed(&mut refused).await;
    assert!(
        answer.is_empty(),
        "served past the cap ({written:?}): {answer}"
    );
    held
}

fn refusals(recorder: &CapturingRecorder) -> Vec<AttributeValue> {
    recorder
        .of(Instrument::Counter(Counter::AdmissionRefused))
        .iter()
        .map(|refusal| {
            assert_eq!(refusal.value, 1.0, "{refusal:?}");
            refusal.get(AttributeKey::LibertyGate).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn a_peer_past_its_cap_counts_one_peer_refusal() {
    let limits = HttpLimits {
        max_connections: 10,
        max_connections_per_peer: 2,
        ..TEST_LIMITS
    };
    let (server, recorder) = recorded(&limits, TrustedProxies::default()).await;
    let _held = one_past_the_cap(&server, 2).await;
    assert_eq!(
        refusals(&recorder),
        [AttributeValue::Static("peer_connections")]
    );
}

#[tokio::test]
async fn trusted_proxies_past_their_cap_count_one_proxy_refusal() {
    let limits = HttpLimits {
        max_connections: 10,
        max_connections_per_peer: 2,
        direct_connection_reserve: 7,
        ..TEST_LIMITS
    };
    let proxies = TrustedProxies::new(["127.0.0.1".parse().unwrap()]);
    let (server, recorder) = recorded(&limits, proxies).await;
    let _held = one_past_the_cap(&server, 3).await;
    assert_eq!(
        refusals(&recorder),
        [AttributeValue::Static("proxy_connections")]
    );
}

#[tokio::test]
async fn a_network_past_its_cap_counts_one_network_refusal() {
    let limits = HttpLimits {
        max_connections: 10,
        max_connections_per_peer: 10,
        max_connections_per_network: 2,
        ..TEST_LIMITS
    };
    let (server, recorder) = recorded(&limits, TrustedProxies::default()).await;
    let _held = one_past_the_cap(&server, 2).await;
    assert_eq!(
        refusals(&recorder),
        [AttributeValue::Static("network_connections")]
    );
}
