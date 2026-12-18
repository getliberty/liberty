//! The proxy upstream. Only the confined harness can opt into loopback TLS.

use crate::intercept::TestCa;
use anyhow::Context as _;
use hyper::{
    Request, Response, Uri,
    body::Incoming,
    http::uri::{Authority, PathAndQuery, Scheme},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use std::net::{Ipv4Addr, SocketAddrV4};

#[derive(Clone, Debug)]
enum Transport {
    Plain(Client<HttpConnector, Incoming>),
    LocalTls(Client<HttpsConnector<HttpConnector>, Incoming>),
}

/// The authority and the only transport allowed to reach it.
#[derive(Clone, Debug)]
pub(super) struct Upstream {
    authority: Authority,
    transport: Transport,
}

impl Upstream {
    /// Parses an origin such as `http://127.0.0.1:7350`; any path must be `/`.
    pub(super) fn parse(origin: &str) -> anyhow::Result<Self> {
        let uri: Uri = origin
            .parse()
            .with_context(|| format!("upstream {origin:?} is not a URI"))?;
        anyhow::ensure!(
            uri.scheme() == Some(&Scheme::HTTP),
            "upstream {origin:?} must be an http:// origin"
        );
        anyhow::ensure!(
            uri.path_and_query().is_none_or(|path| path == "/"),
            "upstream {origin:?} must not have a path"
        );
        let authority = uri
            .authority()
            .with_context(|| format!("upstream {origin:?} has no host"))?
            .clone();
        Ok(Self {
            authority,
            transport: Transport::Plain(Client::builder(TokioExecutor::new()).build_http()),
        })
    }

    /// The private API has an explicit local socket address. No DNS,
    /// alternate schemes or other hosts can receive session traffic.
    pub(super) fn local_tls(origin: &str, ca: &TestCa) -> anyhow::Result<Self> {
        let addr: SocketAddrV4 = origin
            .strip_prefix("https://")
            .context("the session API requires HTTPS")?
            .parse()
            .context("the session API requires an explicit IPv4 address and port")?;
        anyhow::ensure!(
            *addr.ip() == Ipv4Addr::LOCALHOST && addr.port() != 0,
            "the session API must be on IPv4 loopback with a bound port"
        );
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(ca.client_config()?)
            .https_only()
            .enable_http1()
            .build();
        Ok(Self {
            authority: addr.to_string().parse()?,
            transport: Transport::LocalTls(Client::builder(TokioExecutor::new()).build(connector)),
        })
    }

    pub(super) async fn request(
        &self,
        mut request: Request<Incoming>,
    ) -> anyhow::Result<Response<Incoming>> {
        *request.uri_mut() = self.uri(request.uri().path_and_query())?;
        match &self.transport {
            Transport::Plain(client) => client.request(request).await,
            Transport::LocalTls(client) => client.request(request).await,
        }
        .context("forwarding to the upstream")
    }

    /// The upstream URI for a request to `path_and_query` on the proxy.
    pub(super) fn uri(&self, path_and_query: Option<&PathAndQuery>) -> anyhow::Result<Uri> {
        Uri::builder()
            .scheme(match &self.transport {
                Transport::Plain(_) => Scheme::HTTP,
                Transport::LocalTls(_) => Scheme::HTTPS,
            })
            .authority(self.authority.clone())
            .path_and_query(path_and_query.map_or("/", PathAndQuery::as_str))
            .build()
            .context("building the upstream URI")
    }
}

#[cfg(test)]
mod tests {
    use super::Upstream;

    #[test]
    fn keeps_path_and_query() {
        let upstream = Upstream::parse("http://127.0.0.1:7350").unwrap();
        let path = "/v1/data/query/e2e?query=*".parse().unwrap();

        let uri = upstream.uri(Some(&path)).unwrap();

        assert_eq!(uri, "http://127.0.0.1:7350/v1/data/query/e2e?query=*");
    }

    #[test]
    fn session_upstream_is_pinned_to_a_local_tls_socket() {
        let dir = tempfile::tempdir().unwrap();
        let ca =
            crate::intercept::load_or_create_ca(camino::Utf8Path::from_path(dir.path()).unwrap())
                .unwrap();
        for origin in [
            "http://127.0.0.1:7350",
            "https://127.0.0.1:0",
            "https://localhost:7350",
            "https://192.0.2.1:7350",
            "https://127.0.0.1:7350/path",
        ] {
            assert!(Upstream::local_tls(origin, &ca).is_err(), "{origin}");
        }
        let upstream = Upstream::local_tls("https://127.0.0.1:7350", &ca).unwrap();
        let path = "/v1/auth/fetch?sid=ephemeral".parse().unwrap();
        assert_eq!(
            upstream.uri(Some(&path)).unwrap(),
            "https://127.0.0.1:7350/v1/auth/fetch?sid=ephemeral"
        );
    }

    #[test]
    fn rejects_non_http_origins() {
        for origin in [
            "https://127.0.0.1:7350",
            "127.0.0.1:7350",
            "http://h/base",
            "",
        ] {
            assert!(Upstream::parse(origin).is_err(), "{origin}");
        }
    }
}
