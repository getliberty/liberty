//! A minimal HTTP client that talks to a [`TestServer`] with an arbitrary `Host` header.

use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;

use crate::server::TestServer;

/// A response body as it arrives.
type Body = UnsyncBoxBody<Bytes, String>;

/// A fully buffered response.
#[derive(Debug)]
pub struct TestResponse {
    /// The response status.
    pub status: StatusCode,
    /// The response headers.
    pub headers: HeaderMap,
    /// The whole body.
    pub body: Bytes,
}

impl TestResponse {
    /// The body parsed as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("response body is JSON")
    }
}

/// A response whose body is read as it arrives (server-sent events).
/// Dropping it closes the connection.
#[derive(Debug)]
pub struct TestStream {
    /// The response status.
    pub status: StatusCode,
    /// The response headers.
    pub headers: HeaderMap,
    body: Body,
    pending: String,
}

impl TestStream {
    /// The next server-sent event block (the text before a blank line,
    /// e.g. `event: welcome\ndata: {…}` or a `:` comment), or `None` when
    /// the stream ended. Panics when nothing arrives within `wait`.
    pub async fn next_event(&mut self, wait: Duration) -> Option<String> {
        loop {
            if let Some(end) = self.pending.find("\n\n") {
                let event = self.pending[..end].to_owned();
                self.pending.drain(..end + 2);
                return Some(event);
            }
            let frame = tokio::time::timeout(wait, self.body.frame())
                .await
                .expect("an event arrives in time")?
                .expect("the stream is readable");
            if let Ok(data) = frame.into_data() {
                self.pending
                    .push_str(std::str::from_utf8(&data).expect("events are UTF-8"));
            }
        }
    }
}

impl TestServer {
    /// `GET path` with the given `Host` header.
    pub async fn get(&self, host: &str, path: &str) -> TestResponse {
        self.request("GET", host, path, &[]).await
    }

    /// Sends a body-less request with the given `Host` header and extra headers.
    pub async fn request(
        &self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        self.send(method, host, path, headers, "").await
    }

    /// Sends a request with `body` (JSON text or raw bytes, e.g. an
    /// upload), the given `Host` header and extra headers.
    pub async fn send(
        &self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl AsRef<[u8]>,
    ) -> TestResponse {
        let body = Bytes::copy_from_slice(body.as_ref());
        let (parts, body) = self
            .dispatch(method, host, path, headers, body)
            .await
            .into_parts();
        let body = body
            .collect()
            .await
            .expect("response body is readable")
            .to_bytes();
        TestResponse {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }

    /// `GET path`, returning as soon as the response head arrives; the
    /// body is read event by event ([`TestStream::next_event`]).
    pub async fn open_stream(
        &self,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> TestStream {
        let (parts, body) = self
            .dispatch("GET", host, path, headers, Bytes::new())
            .await
            .into_parts();
        TestStream {
            status: parts.status,
            headers: parts.headers,
            body,
            pending: String::new(),
        }
    }

    /// Sends one request and returns the response with its body unread.
    async fn dispatch(
        &self,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Bytes,
    ) -> http::Response<Body> {
        let mut request = Request::builder()
            .method(Method::from_bytes(method.as_bytes()).expect("valid HTTP method"))
            .uri(format!("http://{}{path}", self.addr))
            .header(http::header::HOST, host);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Full::new(body)).expect("valid request");
        let client = Client::builder(TokioExecutor::new()).build_http();
        client
            .request(request)
            .await
            .expect("request reaches the test server")
            .map(|body| body.map_err(|error| error.to_string()).boxed_unsync())
    }
}
