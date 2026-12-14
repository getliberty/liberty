//! The network the hooks see: an HTTP receiver on loopback that records
//! every request and answers from a script (200 once the script is used
//! up), and [`Scripted`], the host resolver the pipeline and the workers
//! ask.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use http::{HeaderMap, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use liberty_manage::webhook::{HostResolver, LookupFailure};
use tokio::net::TcpListener;

/// One request as received.
#[derive(Debug, Clone)]
pub(super) struct Received {
    pub(super) method: http::Method,
    pub(super) path: String,
    pub(super) headers: HeaderMap,
    pub(super) body: Vec<u8>,
}

impl Received {
    pub(super) fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_else(|| panic!("no {name} header"))
    }

    pub(super) fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }
}

/// A scripted answer.
#[derive(Debug, Clone)]
pub(super) struct Reply {
    pub(super) status: StatusCode,
    pub(super) location: Option<String>,
}

impl Reply {
    pub(super) const fn status(status: StatusCode) -> Self {
        Self {
            status,
            location: None,
        }
    }
}

/// The receiver.
#[derive(Clone)]
pub(super) struct Receiver {
    pub(super) addr: SocketAddr,
    received: Arc<Mutex<Vec<Received>>>,
    script: Arc<Mutex<VecDeque<Reply>>>,
}

impl Receiver {
    pub(super) async fn start(script: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let receiver = Self {
            addr: listener.local_addr().expect("address"),
            received: Arc::default(),
            script: Arc::new(Mutex::new(script.into())),
        };
        let serving = receiver.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.expect("accept");
                let this = serving.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| this.clone().answer(request));
                    http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await
                        .expect("serve the connection");
                });
            }
        });
        receiver
    }

    async fn answer(
        self,
        request: http::Request<Incoming>,
    ) -> Result<http::Response<Full<Bytes>>, hyper::Error> {
        let (parts, body) = request.into_parts();
        let body = body.collect().await?.to_bytes().to_vec();
        self.received.lock().expect("lock").push(Received {
            method: parts.method,
            path: parts.uri.path().to_owned(),
            headers: parts.headers,
            body,
        });
        let reply = self.script.lock().expect("lock").pop_front();
        let reply = reply.unwrap_or(Reply::status(StatusCode::OK));
        let mut response = http::Response::builder().status(reply.status);
        if let Some(location) = reply.location {
            response = response.header(http::header::LOCATION, location);
        }
        Ok(response
            .body(Full::new(Bytes::from_static(b"received")))
            .expect("a response"))
    }

    /// What arrived so far, in order.
    pub(super) fn received(&self) -> Vec<Received> {
        self.received.lock().expect("lock").clone()
    }

    /// `http://127.0.0.1:<port><path>`.
    pub(super) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

/// A resolver whose answer the test sets, and which a test can hold
/// (every lookup waits while [`Scripted::gate`] is write-locked; each
/// lookup that starts notifies [`Scripted::entered`]).
#[derive(Default)]
pub(super) struct Scripted {
    found: Mutex<Vec<IpAddr>>,
    pub(super) gate: tokio::sync::RwLock<()>,
    pub(super) entered: tokio::sync::Notify,
}

impl Scripted {
    pub(super) fn answer(&self, addresses: &[IpAddr]) {
        *self.found.lock().expect("lock") = addresses.to_vec();
    }
}

impl HostResolver for Scripted {
    fn resolve<'a>(
        &'a self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, LookupFailure>> + Send + 'a>> {
        Box::pin(async move {
            self.entered.notify_one();
            let _open = self.gate.read().await;
            Ok(self.found.lock().expect("lock").clone())
        })
    }
}
