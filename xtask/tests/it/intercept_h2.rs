//! The intercept proxy speaks HTTP/2 to browsers (ALPN `h2`), with
//! HTTP/1.1 as the fallback.
//!
//! Regression guard: over HTTP/1.1 Studio's listen streams fill the
//! browser's connections and Studio hangs (decision 2026-12-06-native-tls-and-http2).

use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::Request as AxumRequest,
    routing::{get, post},
};
use futures_util::stream;
use http_body_util::{BodyExt, Empty, Full};
use hyper::{
    Request,
    body::Bytes,
    header::{CONTENT_TYPE, HOST},
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use liberty_testkit::STREAMS_PAST_HTTP1_CAP as STREAMS;
use tokio::time::timeout;

use super::intercept::{Intercept, PATIENCE, project_host, serve};

/// The `Host` each upstream request carried.
type Hosts = Arc<Mutex<Vec<String>>>;

fn record(hosts: &Hosts, request: &AxumRequest) {
    let host = request
        .headers()
        .get(HOST)
        .map_or("<none>", |host| host.to_str().unwrap());
    hosts.lock().unwrap().push(host.to_owned());
}

/// An upstream whose `/v1/listen` sends one event, then never ends (like a
/// listener), and whose other paths answer `ok`.
fn upstream(hosts: &Hosts) -> Router {
    let (listen_hosts, other_hosts) = (Arc::clone(hosts), Arc::clone(hosts));
    Router::new()
        .route(
            "/v1/listen",
            get(move |request: AxumRequest| {
                record(&listen_hosts, &request);
                async move {
                    let welcome = stream::once(async { Ok::<_, Infallible>("data: welcome\n\n") });
                    let events = futures_util::StreamExt::chain(welcome, stream::pending());
                    (
                        [(CONTENT_TYPE, "text/event-stream")],
                        Body::from_stream(events),
                    )
                }
            }),
        )
        .fallback(move |request: AxumRequest| {
            record(&other_hosts, &request);
            async { "ok" }
        })
}

#[tokio::test]
async fn h2_carries_many_listen_streams_and_a_request_over_one_connection() {
    let hosts = Hosts::default();
    let harness = Intercept::to(serve(upstream(&hosts)).await).await;
    let tls = harness
        .connect_offering(&project_host(), &[b"h2", b"http/1.1"])
        .await
        .unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let (sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
    tokio::spawn(connection);
    let get = |path: &str| {
        Request::get(format!("https://{}{path}", project_host()))
            .body(Empty::<Bytes>::new())
            .unwrap()
    };

    // Every stream stays open (held in `open`) while the next one starts.
    let mut open = Vec::new();
    for _ in 0..STREAMS {
        let response = timeout(PATIENCE, sender.clone().send_request(get("/v1/listen")))
            .await
            .expect("a listen stream opens while the others stay open")
            .unwrap();
        for hop_by_hop in ["connection", "keep-alive", "transfer-encoding", "upgrade"] {
            assert!(!response.headers().contains_key(hop_by_hop), "{hop_by_hop}");
        }
        let mut body = response.into_body();
        let first = timeout(PATIENCE, body.frame())
            .await
            .expect("the first event streams through, unbuffered")
            .unwrap()
            .unwrap();
        assert_eq!(first.into_data().unwrap(), "data: welcome\n\n");
        open.push(body);
    }
    let response = timeout(PATIENCE, sender.clone().send_request(get("/v1/query")))
        .await
        .expect("a request is answered beside the open streams")
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();

    assert_eq!(body, "ok");
    assert_eq!(*hosts.lock().unwrap(), vec![project_host(); STREAMS + 1]);
}

#[tokio::test]
async fn an_http1_only_client_still_gets_http1() {
    let harness = Intercept::to(serve(upstream(&Hosts::default())).await).await;

    let tls = harness
        .connect_offering(&project_host(), &[b"http/1.1"])
        .await
        .unwrap();

    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
}

/// A request body sent over HTTP/2 reaches the HTTP/1.1 upstream whole
/// (a mutation as Studio sends it), and the answer comes back.
#[tokio::test]
async fn a_post_body_over_h2_reaches_the_http1_upstream() {
    let echo = Router::new().route(
        "/v1/mutate",
        post(|request: AxumRequest| async move {
            let version = format!("{:?}", request.version());
            let body = request.into_body().collect().await.unwrap().to_bytes();
            format!("{version} {}", String::from_utf8(body.to_vec()).unwrap())
        }),
    );
    let harness = Intercept::to(serve(echo).await).await;
    let tls = harness
        .connect_offering(&project_host(), &[b"h2"])
        .await
        .unwrap();
    let (mut sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
    tokio::spawn(connection);
    let mutation = r#"{"mutations":[{"create":{"_type":"post"}}]}"#;
    let request = Request::post(format!("https://{}/v1/mutate", project_host()))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(mutation)))
        .unwrap();

    let response = timeout(PATIENCE, sender.send_request(request))
        .await
        .expect("the mutation is answered")
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();

    assert_eq!(body, format!("HTTP/1.1 {mutation}"));
}
