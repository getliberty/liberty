//! The HTTP side: the in-process server of `liberty-testkit` (the real
//! router over a real store) and a keep-alive hyper client, which sends
//! what `@sanity/client` sends (project host, bearer token, a versioned path).

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use http::{Method, Request as HttpRequest, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use liberty_auth::{DevToken, DevTokenAuthenticator, User};
use liberty_core::Limits;
use liberty_store::{ScanLimitKind, Store};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::load::PROJECT;
use crate::workloads::Request;

/// The API version the benchmark speaks (Studio's current).
const VERSION: &str = "v2025-02-19";
/// The bearer token of the benchmark's administrator (at least
/// `DevToken::MIN_LEN` bytes).
const TOKEN: &str = "read-path-bench-token-0123456789abcdef";

/// A response that was not 200.
#[derive(Debug)]
pub(crate) struct Rejected {
    pub(crate) status: StatusCode,
    path: String,
    body: String,
    scan_limit: bool,
}

impl Rejected {
    /// Whether this is the typed scan-limit refusal (400, the store's
    /// `ScanTooLarge`): the only failure a workload may show.
    pub(crate) fn is_scan_limit(&self) -> bool {
        self.scan_limit
    }
}

/// Whether a response is one of the store's scan-limit refusals: a 400
/// whose `error.description` is exactly one of `refusals`
/// (`Store::scan_limit_refusal`). A body that is not that JSON is some
/// other rejection, reported as it is.
fn is_scan_limit(status: StatusCode, body: &[u8], refusals: &[String]) -> bool {
    status == StatusCode::BAD_REQUEST
        && serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|json| {
            json["error"]["description"]
                .as_str()
                .is_some_and(|description| refusals.iter().any(|r| r == description))
        })
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GET {}: {}: {}", self.path, self.status, self.body)
    }
}

impl std::error::Error for Rejected {}

/// A running server and a client that talks to it.
#[derive(Debug)]
pub(crate) struct Http {
    server: TestServer,
    client: Client<HttpConnector, Full<Bytes>>,
    dataset: String,
    /// The texts of the store's scan-limit refusals.
    scan_refusals: Vec<String>,
}

impl Http {
    /// Serves `store` with production's request limits and an
    /// administrator token (drafts are read through it).
    pub(crate) async fn start(store: Store, dataset: &str) -> Result<Self> {
        let token = DevToken::new(TOKEN.to_owned())?;
        let admin = User::dev(
            "read-path",
            "Read path",
            "read-path@example.test",
            "read-path",
        );
        let projects = BTreeSet::from([PROJECT.parse()?]);
        let scan_refusals = [ScanLimitKind::Rows, ScanLimitKind::Bytes]
            .map(|kind| {
                store
                    .scan_limit_refusal(kind, Limits::DEFAULT.query.memory)
                    .to_string()
            })
            .to_vec();
        let state = builder_with_store(store)
            .auth(Arc::new(DevTokenAuthenticator::new(
                &token, admin, projects,
            )))
            .limits(Limits::DEFAULT.http)
            .build()
            .context("the benchmark's API state")?;
        Ok(Self {
            server: spawn_server(state).await,
            client: Client::builder(TokioExecutor::new()).build_http(),
            dataset: dataset.to_owned(),
            scan_refusals,
        })
    }

    /// The request path and query string of `request`.
    fn path(&self, request: &Request) -> String {
        match request {
            Request::Doc { id } => format!("/{VERSION}/data/doc/{}/{id}", self.dataset),
            Request::Query {
                text,
                perspective,
                params,
                ..
            } => {
                let mut pairs = vec![
                    format!("perspective={perspective}"),
                    format!("query={}", encode(text)),
                ];
                pairs.extend(params.iter().map(|(name, value)| {
                    format!(
                        "{}={}",
                        encode(&format!("${name}")),
                        encode(&value.to_string())
                    )
                }));
                format!("/{VERSION}/data/query/{}?{}", self.dataset, pairs.join("&"))
            }
        }
    }

    /// Sends `request` and returns the body of a 200 response.
    pub(crate) async fn get(&self, request: &Request) -> Result<Bytes> {
        let path = self.path(request);
        let http = HttpRequest::builder()
            .method(Method::GET)
            .uri(format!("{}{path}", self.server.base_url))
            .header(http::header::HOST, format!("{PROJECT}.localhost"))
            .header(http::header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Full::new(Bytes::new()))?;
        let response = self
            .client
            .request(http)
            .await
            .with_context(|| format!("GET {path}"))?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        if status != StatusCode::OK {
            return Err(Rejected {
                status,
                path,
                scan_limit: is_scan_limit(status, &body, &self.scan_refusals),
                body: String::from_utf8_lossy(&body[..body.len().min(300)]).into_owned(),
            }
            .into());
        }
        Ok(body)
    }

    /// Closes the server, waiting for its connections.
    pub(crate) async fn shutdown(self) {
        drop(self.client);
        self.server.shutdown().await;
    }
}

fn encode(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use liberty_store::{ScanLimitKind, StoreError};
    use serde_json::json;

    use super::is_scan_limit;

    fn refusals() -> Vec<String> {
        [ScanLimitKind::Rows, ScanLimitKind::Bytes]
            .map(|kind| {
                StoreError::ScanTooLarge {
                    kind,
                    limit: 1 << 20,
                }
                .to_string()
            })
            .to_vec()
    }

    fn lake_error(description: &str) -> Vec<u8> {
        json!({"error": {"type": "validationError", "description": description}})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn the_store_refusals_are_the_scan_limit() {
        for text in refusals() {
            assert!(is_scan_limit(
                StatusCode::BAD_REQUEST,
                &lake_error(&text),
                &refusals()
            ));
        }
    }

    #[test]
    fn other_rejections_are_not_the_scan_limit() {
        let rows = refusals()[0].clone();
        for (status, body) in [
            (StatusCode::BAD_REQUEST, lake_error("invalid query")),
            (StatusCode::BAD_REQUEST, rows.clone().into_bytes()),
            (StatusCode::INTERNAL_SERVER_ERROR, lake_error(&rows)),
        ] {
            assert!(!is_scan_limit(status, &body, &refusals()));
        }
    }
}
