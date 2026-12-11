//! The streamable HTTP transport: rmcp's `StreamableHttpService` behind an
//! authentication layer, mounted by the server binary (plan task MV3).
//!
//! - Every request presents `Authorization: Bearer <token>`, parsed by
//!   liberty-auth's one strict parser (`Credentials::from_headers`: one
//!   header, the token visible ASCII); a missing, malformed or refused
//!   token answers 401 with `WWW-Authenticate: Bearer
//!   realm="liberty"` by default. OAuth listeners instead advertise
//!   metadata and distinguish insufficient scope (403) from refusal (401).
//!   A token that cannot be checked answers 503 (lookups saturated) or 500
//!   (credential store unreadable, cause logged), never 401. A request
//!   that also names `access_token` in its query uses two methods at once
//!   and answers 400 `invalid_request` (RFC 6750 §2.3, §3.1); a query
//!   token alone is no supported credential and answers the plain 401.
//!   The caller, its token and its [`ClientKey`] go into the request's
//!   extensions, where the server reads them (`principal.rs`).
//! - Stateless: no sessions, so no session can stand in for a credential or
//!   be hijacked, and none needs a cap. A 2026-07-28 client confirms a
//!   destructive call by round trip; an older client cannot be asked over
//!   HTTP and gets `confirmation_unavailable` (fail closed).
//! - rmcp checks `Host` against [`HttpConfig::allowed_hosts`] (DNS
//!   rebinding; an empty list, which rmcp reads as every host, is refused
//!   at startup) and `Origin` against [`HttpConfig::allowed_origins`] with
//!   validation always on (rmcp's default, an empty list, turns it off;
//!   here it refuses every browser), answering 403; and caps the body at
//!   `McpLimits::max_request_bytes` (413).

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::InvalidHeaderValue;
use http::header::WWW_AUTHENTICATE;
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty};
use liberty_core::ClientAddress;
use liberty_manage::{ClientKey, Credentials, MalformedAuthorization};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::auth::{AuthFailure, BearerToken};
use crate::error::{Error, Result};
use crate::gateway::Gateway;
use crate::principal::HttpCaller;
use crate::server::{McpConfig, McpServer};

/// The response of the MCP HTTP service (rmcp's own response type).
pub type HttpResponse = Response<BoxBody<Bytes, Infallible>>;

/// Where the HTTP service may be reached from. The listener must insert
/// a trusted [`ClientAddress`] extension on every request.
#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// `Host` values (`name` or `name:port`) the service answers; any other
    /// is refused with 403. Never empty: [`streamable_http`] refuses an
    /// empty list.
    pub allowed_hosts: Vec<String>,
    /// Browser origins (`scheme://host:port`, `:*` for any port) allowed to
    /// call; a request carrying any other `Origin` is refused with 403, and
    /// with an empty list every `Origin` is. A request without `Origin`
    /// (not a browser) passes. Browser clients are not supported: the
    /// service answers no CORS preflight and sends no CORS headers, so a
    /// browser cannot read its answers even from an allowed origin.
    pub allowed_origins: Vec<String>,
}

type Inner<G> = StreamableHttpService<McpServer<G>, NeverSessionManager>;

/// The MCP endpoint as a tower service; see the module docs.
pub struct McpHttpService<G: Gateway> {
    challenges: Arc<Challenges>,
    inner: Inner<G>,
    gateway: Arc<G>,
}

impl<G: Gateway> Clone for McpHttpService<G> {
    fn clone(&self) -> Self {
        Self {
            challenges: Arc::clone(&self.challenges),
            inner: self.inner.clone(),
            gateway: Arc::clone(&self.gateway),
        }
    }
}

/// The MCP endpoint over streamable HTTP, offering the same tools as
/// stdio. The tool table is built once here and shared by every request.
///
/// # Errors
/// [`Error::NoAllowedHosts`] when `http` allows no host; a schema error
/// when a catalog row cannot be a tool.
pub fn streamable_http<G: Gateway>(
    gateway: Arc<G>,
    http: HttpConfig,
    config: &McpConfig,
) -> Result<McpHttpService<G>> {
    if http.allowed_hosts.is_empty() {
        return Err(Error::NoAllowedHosts);
    }
    let server = McpServer::per_request(Arc::clone(&gateway), config)?;
    let rmcp_config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(http.allowed_hosts)
        .with_allowed_origins(http.allowed_origins)
        .enforce_origin_validation()
        .with_max_request_body_bytes(config.limits.max_request_bytes);
    let inner = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        rmcp_config,
    );
    Ok(McpHttpService {
        inner,
        gateway,
        challenges: Arc::new(Challenges::local()),
    })
}

type ResponseFuture =
    Pin<Box<dyn Future<Output = std::result::Result<HttpResponse, Infallible>> + Send>>;

impl<G, B> tower::Service<Request<B>> for McpHttpService<G>
where
    G: Gateway,
    B: Send + 'static,
    Inner<G>: tower::Service<Request<B>, Response = HttpResponse, Error = Infallible>,
    <Inner<G> as tower::Service<Request<B>>>::Future: Send + 'static,
{
    type Response = HttpResponse;
    type Error = Infallible;
    type Future = ResponseFuture;

    fn poll_ready(
        &mut self,
        context: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), Infallible>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        let challenges = Arc::clone(&self.challenges);
        let mut inner = self.inner.clone();
        let gateway = Arc::clone(&self.gateway);
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            let Some(token) = bearer(&parts.headers) else {
                return Ok(challenge(StatusCode::UNAUTHORIZED, &challenges.missing));
            };
            if names_query_token(&parts.uri) {
                return Ok(challenge(StatusCode::BAD_REQUEST, &challenges.malformed));
            }
            let caller = match gateway.authenticate(&token).await {
                Ok(caller) => caller,
                Err(failure) => return Ok(not_authenticated(&failure, &challenges)),
            };
            let Some(address) = parts.extensions.get::<ClientAddress>().copied() else {
                tracing::error!("MCP router missing resolved client address");
                return Ok(empty(StatusCode::INTERNAL_SERVER_ERROR));
            };
            let client = ClientKey::from(address);
            parts.extensions.insert(HttpCaller {
                token,
                caller,
                client,
            });
            inner.call(Request::from_parts(parts, body)).await
        })
    }
}

/// The token of `Authorization: Bearer <token>`, parsed by auth's one
/// strict parser ([`Credentials::from_headers`]), or `None` when there is
/// no token or the header is malformed (a second header, bytes other than
/// visible ASCII, another scheme): both answer 401 without saying why.
fn bearer(headers: &HeaderMap) -> Option<BearerToken> {
    match Credentials::from_headers(headers) {
        Ok(Credentials::Bearer(token)) => BearerToken::new(token),
        Ok(Credentials::Anonymous) | Err(MalformedAuthorization) => None,
    }
}

/// Whether the query has an RFC 6750 §2.3 `access_token` parameter. OAuth
/// clients send the name unencoded; any other spelling is an ordinary parameter.
fn names_query_token(uri: &http::Uri) -> bool {
    uri.query().is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split_once('=').map_or(pair, |(name, _)| name) == "access_token")
    })
}

/// The answer to a token that proves no caller: 401 only when it was
/// refused; 503 when lookups are saturated, 500 (cause logged, never sent)
/// when the credential store cannot be read, so a client never discards a
/// good token over a busy or broken store.
fn not_authenticated(failure: &AuthFailure, challenges: &Challenges) -> HttpResponse {
    let status = match failure {
        AuthFailure::Refused => return challenge(StatusCode::UNAUTHORIZED, &challenges.invalid),
        AuthFailure::InsufficientScope => {
            return challenge(StatusCode::FORBIDDEN, &challenges.insufficient);
        }
        AuthFailure::Busy => StatusCode::SERVICE_UNAVAILABLE,
        AuthFailure::Unavailable(_) => {
            tracing::error!(error = %failure, "MCP over HTTP could not check a token");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    empty(status)
}

fn empty(status: StatusCode) -> HttpResponse {
    let mut response = Response::new(Empty::<Bytes>::new().boxed());
    *response.status_mut() = status;
    response
}

fn challenge(status: StatusCode, value: &HeaderValue) -> HttpResponse {
    let mut response = empty(status);
    response
        .headers_mut()
        .insert(WWW_AUTHENTICATE, value.clone());
    response
}

/// The challenge of a listener with native bearer credentials.
const LOCAL_CHALLENGE: &str = r#"Bearer realm="liberty""#;

/// One `WWW-Authenticate` value per RFC 6750 outcome, built once.
struct Challenges {
    missing: HeaderValue,
    malformed: HeaderValue,
    invalid: HeaderValue,
    insufficient: HeaderValue,
}

impl Challenges {
    /// Native credentials: a refusal says nothing about why. Only a request
    /// that is malformed whatever its token names its RFC 6750 §3.1 code.
    fn local() -> Self {
        let realm = HeaderValue::from_static(LOCAL_CHALLENGE);
        Self {
            missing: realm.clone(),
            malformed: HeaderValue::from_static(
                r#"Bearer realm="liberty", error="invalid_request""#,
            ),
            invalid: realm.clone(),
            insufficient: realm,
        }
    }

    /// OAuth: `base` without an error code, then with each RFC 6750 §3.1
    /// code, as MCP clients need to tell a dead token from a missing scope.
    fn oauth(base: &str) -> std::result::Result<Self, InvalidHeaderValue> {
        let with = |code: &str| HeaderValue::from_str(&format!(r#"{base}, error="{code}""#));
        Ok(Self {
            missing: HeaderValue::from_str(base)?,
            malformed: with("invalid_request")?,
            invalid: with("invalid_token")?,
            insufficient: with("insufficient_scope")?,
        })
    }
}

impl<G: Gateway> McpHttpService<G> {
    /// Challenge with `base`, an RFC 6750 `Bearer` challenge that names the
    /// protected resource metadata, in place of the local realm. Each
    /// refusal appends its error code.
    ///
    /// # Errors
    /// [`Error::Challenge`] when `base` cannot be a header value.
    pub fn with_oauth_challenges(mut self, base: &str) -> Result<Self> {
        self.challenges = Arc::new(Challenges::oauth(base).map_err(Error::Challenge)?);
        Ok(self)
    }
}
