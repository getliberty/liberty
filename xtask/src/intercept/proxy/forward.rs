//! Request forwarding: one decrypted request in, the same request (minus
//! hop-by-hop headers) to the upstream over HTTP/1.1, its response
//! streamed back. The upstream `Host` is the host the client addressed,
//! read as Liberty reads it ([`request_host`]: an HTTP/2 request names it
//! in `:authority`); a request whose host cannot be read (none, not UTF-8,
//! a `Host` header that contradicts the authority) is answered 400 here.

use std::{convert::Infallible, sync::Arc};

use camino::Utf8PathBuf;
use http_body_util::{Either, Full};
use hyper::{
    Method, Request, Response, StatusCode, Version,
    body::{Bytes, Incoming},
    header::{CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderValue},
};
use liberty_api::{HostError, request_host};
use liberty_wire::hosts::HostName;

use super::{
    access_log::AccessLog,
    headers::{requested_upgrade, strip_hop_by_hop},
    upgrade,
    upstream::Upstream,
};
use crate::intercept::{hosts::HostPolicy, preview};

/// A response body: the upstream's, streamed, or the proxy's own error.
pub(super) type ForwardBody = Either<Incoming, Full<Bytes>>;

#[derive(Clone, Debug)]
pub(super) struct Forwarder {
    upstream: Upstream,
    access_log: Arc<AccessLog>,
    preview_dir: Option<Utf8PathBuf>,
}

impl Forwarder {
    pub(super) fn new(
        upstream: Upstream,
        access_log: Arc<AccessLog>,
        preview_dir: Option<Utf8PathBuf>,
    ) -> Self {
        Self {
            upstream,
            access_log,
            preview_dir,
        }
    }

    /// Routes `request` by [`HostPolicy`] (Liberty upstream for `Serve`,
    /// vendored preview iframe for `ServePreview`, `421` + refusal record for
    /// any other host) and logs its outcome; an unreadable host is a 400, an
    /// upstream failure a 502.
    pub(super) async fn handle(
        self,
        request: Request<Incoming>,
    ) -> Result<Response<ForwardBody>, Infallible> {
        let method = request.method().clone();
        let head_only = method == Method::HEAD;
        // Keep the original URI for forwarding only. Queries can contain
        // single-use login codes or private content, and development login
        // puts its secret in a path segment.
        let path = request.uri().path();
        let path = if path.contains(liberty_api::DEV_PROVIDER) {
            "/auth/login/[redacted]"
        } else {
            path
        };
        let host = request_host(request.headers(), request.uri()).map(str::to_owned);
        let (line, response) = match host {
            Ok(host) => {
                let line = format!("{method} {host}{path}");
                let response = self.dispatch(request, &host, &line, head_only).await;
                (line, response)
            }
            Err(error) => {
                let line = format!("{method} -{path}");
                self.access_log.log(format_args!("{line} refused: {error}"));
                (
                    line,
                    answer(StatusCode::BAD_REQUEST, &host_refusal(&error), head_only),
                )
            }
        };
        self.access_log
            .log(format_args!("{line} -> {}", response.status().as_u16()));
        Ok(response)
    }

    async fn dispatch(
        &self,
        request: Request<Incoming>,
        host: &str,
        line: &str,
        head_only: bool,
    ) -> Response<ForwardBody> {
        match HostPolicy::of(host) {
            Some(HostPolicy::ServePreview) => self.serve_preview(&request, head_only).await,
            Some(HostPolicy::Serve) => {
                let host = host_value(host);
                self.forward(request, host).await.unwrap_or_else(|error| {
                    self.access_log
                        .log(format_args!("{line} failed upstream: {error:#}"));
                    answer(
                        StatusCode::BAD_GATEWAY,
                        &format!("upstream unreachable: {error:#}"),
                        head_only,
                    )
                })
            }
            Some(HostPolicy::RefusedInert { .. }) | None => {
                let name = HostName::parse(host).as_str();
                self.access_log.refused_host(name);
                answer(
                    StatusCode::MISDIRECTED_REQUEST,
                    &format!("refused host {name}"),
                    head_only,
                )
            }
        }
    }

    async fn serve_preview(
        &self,
        request: &Request<Incoming>,
        head_only: bool,
    ) -> Response<ForwardBody> {
        let Some(root) = self.preview_dir.as_deref() else {
            return answer(
                StatusCode::SERVICE_UNAVAILABLE,
                "preview iframe static root is not configured for this proxy",
                head_only,
            );
        };
        preview::serve(root, request.method(), request.uri())
            .await
            .map(Either::Right)
    }

    async fn forward(
        &self,
        mut request: Request<Incoming>,
        host: HeaderValue,
    ) -> anyhow::Result<Response<ForwardBody>> {
        let upgrade = requested_upgrade(request.headers());
        let client_upgrade = upgrade.is_some().then(|| hyper::upgrade::on(&mut request));
        request.headers_mut().insert(HOST, host);
        // The upstream connection is HTTP/1.1 whatever the client spoke.
        *request.version_mut() = Version::HTTP_11;
        strip_hop_by_hop(request.headers_mut(), upgrade);

        let mut response = self.upstream.request(request).await?;

        let switched = response.status() == StatusCode::SWITCHING_PROTOCOLS;
        let accepted_upgrade = switched
            .then(|| requested_upgrade(response.headers()))
            .flatten();
        if let (Some(client), Some(_)) = (client_upgrade, &accepted_upgrade) {
            let upstream = hyper::upgrade::on(&mut response);
            upgrade::tunnel(client, upstream, Arc::clone(&self.access_log));
        }
        strip_hop_by_hop(response.headers_mut(), accepted_upgrade);
        Ok(response.map(Either::Left))
    }
}

/// `host` as the upstream `Host` header. `request_host` returns either a
/// `Host` header's text or a parsed URI authority (visible ASCII), both
/// valid header values, so the conversion cannot fail.
#[expect(
    clippy::expect_used,
    reason = "request_host only returns header text or a URI authority, both valid header values"
)]
fn host_value(host: &str) -> HeaderValue {
    HeaderValue::from_str(host).expect(
        "request_host returns a header value's text or an authority, both valid header values",
    )
}

fn host_refusal(error: &HostError) -> String {
    format!("the request's host cannot be read: {error}")
}

/// [`text_answer`] as a forwarded response.
fn answer(status: StatusCode, message: &str, head_only: bool) -> Response<ForwardBody> {
    text_answer(status, message, head_only).map(Either::Right)
}

/// The proxy's own answer, also for the preview iframe it serves: `status`
/// with `message` as plain text (empty body on `HEAD`, keeping
/// `Content-Length` per RFC 9110).
pub(in crate::intercept) fn text_answer(
    status: StatusCode,
    message: &str,
    head_only: bool,
) -> Response<Full<Bytes>> {
    let body = format!("Liberty intercept proxy: {message}\n");
    let len = body.len();
    let payload = if head_only {
        Bytes::new()
    } else {
        Bytes::from(body)
    };
    let mut response = Response::new(Full::new(payload));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(CONTENT_LENGTH, HeaderValue::from(len));
    response
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use camino::{Utf8Path, Utf8PathBuf};
    use http_body_util::{BodyExt as _, Full};
    use hyper::{
        Request, StatusCode,
        body::Bytes,
        header::{CONTENT_TYPE, HOST},
        service::service_fn,
    };
    use hyper_util::rt::TokioIo;

    use super::Forwarder;
    use crate::intercept::{
        PREVIEW_HOST,
        proxy::{access_log::AccessLog, upstream::Upstream},
    };

    async fn round_trip(
        forwarder: Forwarder,
        request: Request<Full<Bytes>>,
    ) -> (StatusCode, Option<String>, String) {
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let server = tokio::spawn(async move {
            let service = service_fn(move |req| forwarder.clone().handle(req));
            hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(server_io), service)
                .await
                .unwrap();
        });
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(client_io))
            .await
            .unwrap();
        tokio::spawn(conn);
        let response = sender.send_request(request).await.unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        drop(sender);
        server.await.unwrap();
        (
            status,
            content_type,
            String::from_utf8(body.to_vec()).unwrap(),
        )
    }

    #[tokio::test]
    async fn access_log_omits_query_values_and_login_secrets_on_all_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = Utf8Path::from_path(dir.path()).unwrap().join("proxy.log");
        let log = Arc::new(AccessLog::create(&log_path).unwrap());
        let proxy = Forwarder::new(Upstream::parse("http://127.0.0.1:1").unwrap(), log, None);
        for (host, status) in [
            (PREVIEW_HOST, StatusCode::SERVICE_UNAVAILABLE),
            ("unknown.sanity.io", StatusCode::MISDIRECTED_REQUEST),
        ] {
            for path in [
                "/v1/auth/fetch?sid=exchange-canary",
                "/v1/auth/login/liberty-dev/secret-canary?origin=origin-canary",
                "/v1/data/query/demo?query=content-canary",
            ] {
                let request = Request::get(path)
                    .header(HOST, host)
                    .body(Full::new(Bytes::new()))
                    .unwrap();
                assert_eq!(round_trip(proxy.clone(), request).await.0, status);
            }
        }
        let text = std::fs::read_to_string(log_path).unwrap();
        assert!(text.contains("/v1/auth/fetch -> 503"));
        assert!(text.contains("/v1/data/query/demo -> 421"));
        assert!(!text.contains("canary"));
    }

    #[tokio::test]
    async fn forwarder_dispatches_preview_host_locally_and_returns_503_when_unconfigured() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(dist.join("assets")).unwrap();
        std::fs::write(dist.join("index.html"), "<html>ok</html>").unwrap();
        std::fs::write(dist.join("assets").join("app.js"), "export default 1;").unwrap();

        let upstream = Upstream::parse("http://127.0.0.1:1").unwrap();
        let log = Arc::new(AccessLog::create(&root.join("access.log")).unwrap());

        let configured = Forwarder::new(
            upstream.clone(),
            Arc::clone(&log),
            Some(Utf8PathBuf::from(&dist)),
        );
        let (status, ct, body) = round_trip(
            configured.clone(),
            Request::get("/assets/app.js")
                .header(HOST, PREVIEW_HOST)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/javascript; charset=utf-8"));
        assert_eq!(body, "export default 1;");

        let (status, ct, body) = round_trip(
            configured.clone(),
            Request::get("/spa/route?x=1")
                .header(HOST, PREVIEW_HOST)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(body, "<html>ok</html>");

        // Mixed case and explicit `:443` port still dispatch to the preview host.
        let (status, ct, body) = round_trip(
            configured,
            Request::get("/")
                .header(HOST, "TEST-STUDIO-PREVIEW-IFRAME.SANITY.DEV:443")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(body, "<html>ok</html>");

        let unconfigured = Forwarder::new(upstream, Arc::clone(&log), None);
        let (status, _, body) = round_trip(
            unconfigured.clone(),
            Request::get("/")
                .header(HOST, PREVIEW_HOST)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("not configured"), "{body}");

        // HEAD on an unconfigured preview returns 503 with an empty body (RFC 9110).
        let (status, _, body) = round_trip(
            unconfigured.clone(),
            Request::head("/")
                .header(HOST, PREVIEW_HOST)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, "");

        // Non-served hosts (inert or unknown) never reach upstream: 421 + refusal record.
        for host in ["ppsg7ml5.apicdn.sanity.io:443", "unknown.sanity.io"] {
            let (status, _, _) = round_trip(
                unconfigured.clone(),
                Request::get("/")
                    .header(HOST, host)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{host}");
        }
        let refused: Vec<String> = log
            .refused_hosts()
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        assert_eq!(refused, ["ppsg7ml5.apicdn.sanity.io", "unknown.sanity.io"]);
    }
}
