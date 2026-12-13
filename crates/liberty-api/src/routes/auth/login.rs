//! The dev login (`GET /v{v}/auth/login/liberty-dev/<secret>?origin=…`),
//! the shared `GET /v{v}/auth/fetch?sid=…` token exchange, and the shared
//! redirect / private-header helpers used by both dev login and password login.
//!
//! **Security (human review; security audit 2026-12-03, SEC-3):** a dev login
//! starts only with the server's per-start login secret as the last path
//! segment (compared in constant time, `DevLogin::admits`). A missing or wrong
//! secret is the same 404 as a disabled dev login, and the secret is never
//! echoed. Redirects go through `redirect::login_redirect` (the project's
//! allowed origins for Studio `type=dual`, except one only the project
//! stores: the dev token cannot be bound to it, `AdmittedRedirect::unbound`;
//! strict loopback
//! `http://localhost:<port>`, `http://127.0.0.1:<port>`, or
//! `http://[::1]:<port>` for CLI `type=token`).
//! Every answer carries `Referrer-Policy: no-referrer` and
//! `Cache-Control: no-store`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use http::header::{CACHE_CONTROL, LOCATION, REFERRER_POLICY};
use http::{HeaderMap, HeaderValue, StatusCode, Uri};
use liberty_auth::{
    AuthError, DevLogin, IssuedSession, LoginRedirect, LoginSecret, SidExchangeError,
};
use liberty_core::{ApiVersion as CoreApiVersion, ProjectId};
use liberty_wire::control::auth::{FetchQuery, LoginQuery, TokenResponse};
use serde::Deserialize;

use crate::error::{ApiError, BadRequestKind, NotFoundKind, RequiredExtension};
use crate::extract::{ApiVersion, Host, QueryParams};
use crate::framework::{Scope, or_not_implemented};
use crate::host::request_host;
use crate::serve::transport::ConnectionScheme;
use crate::state::{AppState, PasswordLogin};

use super::redirect::{LoginHost, query_redirect};

/// The dev login provider's name: `providers[].name` of `/auth/providers`
/// and the `provider` of the user the dev token or dev login proves
/// (`/users/me`). The one home of this name (`.config/facts.toml`); the
/// route paths below end in it (pinned by a test, since a route path must
/// be one literal).
pub const DEV_PROVIDER: &str = "liberty-dev";

/// The dev login provider's URL path (`/auth/providers`); its last
/// segment is [`DEV_PROVIDER`]. Without the secret it is always 404.
pub(super) const DEV_LOGIN_PATH: &str = "/{version}/auth/login/liberty-dev";

/// The dev login route: [`DEV_LOGIN_PATH`] plus the login secret.
pub(super) const DEV_LOGIN_SECRET_PATH: &str = "/{version}/auth/login/liberty-dev/{secret}";

/// The path that starts a dev login with `secret` (API version `v1`): what
/// the server prints at start, for a Studio's login provider URL.
pub fn dev_login_path(secret: &LoginSecret) -> String {
    DEV_LOGIN_SECRET_PATH
        .replacen("{version}", &CoreApiVersion::V1.to_string(), 1)
        .replacen("{secret}", secret.expose(), 1)
}

pub(super) fn login_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(login), Scope::Versioned)
}

pub(super) fn login_without_secret_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(login_without_secret), Scope::Versioned)
}

pub(super) fn fetch_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(fetch), Scope::Versioned)
}

/// The login secret path segment of [`DEV_LOGIN_SECRET_PATH`].
#[derive(Deserialize)]
struct SecretSegment {
    secret: String,
}

#[expect(
    clippy::too_many_arguments,
    reason = "axum handler extractors for version, state, host target, scheme, path, query, headers and uri"
)]
async fn login(
    ApiVersion(version): ApiVersion,
    State(state): State<Arc<AppState>>,
    Host(target): Host,
    scheme: Option<Extension<ConnectionScheme>>,
    Path(SecretSegment { secret }): Path<SecretSegment>,
    QueryParams(query): QueryParams<LoginQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    private(
        start(
            &state,
            version,
            target.project(),
            scheme.as_deref(),
            &secret,
            &query,
            &headers,
            &uri,
        )
        .await,
    )
}

/// Checks the secret and the origin (Studio CORS allowlist or CLI loopback),
/// issues a single-use sid, and redirects via [`LoginRedirect`].
#[expect(
    clippy::too_many_arguments,
    reason = "pure handler helper taking extracted request parts"
)]
async fn start(
    state: &AppState,
    version: CoreApiVersion,
    host_project: Option<&ProjectId>,
    scheme: Option<&ConnectionScheme>,
    secret: &str,
    query: &LoginQuery,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<Response, ApiError> {
    let dev_login = enabled(state)?;
    if !dev_login.admits(secret) {
        return Err(not_enabled());
    }
    let redirect = query_redirect(state, LoginHost::of(host_project), query)
        .await?
        .unbound()?;
    let fetch_base = fetch_base_url(version, scheme, headers, uri, "GET /auth/login")?;
    let sid = dev_login
        .issue(Instant::now())
        .map_err(sid_exchange_error)?;
    redirect_response(StatusCode::FOUND, &redirect, &sid, &fetch_base)
}

/// The same local session handoff for password and linked sign-in.
pub(super) fn issue_session(
    login: &PasswordLogin,
    session: IssuedSession,
    redirect: &LoginRedirect,
    fetch_base: &str,
) -> Result<Response, ApiError> {
    let sid = login
        .sids
        .issue(session.token, Instant::now())
        .map_err(sid_exchange_error)?;
    redirect_response(StatusCode::SEE_OTHER, redirect, &sid, fetch_base)
}

fn redirect_response(
    status: StatusCode,
    redirect: &LoginRedirect,
    sid: &liberty_auth::SessionId,
    fetch_base: &str,
) -> Result<Response, ApiError> {
    let mut location = HeaderValue::try_from(redirect.build_location(sid, fetch_base))
        .map_err(|error| ApiError::internal(format!("redirect location: {error}")))?;
    location.set_sensitive(true);
    Ok((status, [(LOCATION, location)]).into_response())
}

/// The provider URL without the secret: the same 404 as a wrong secret.
async fn login_without_secret(_: ApiVersion) -> Response {
    private(not_enabled())
}

/// Trades a single-use `sid` (from password login or dev login) for its token.
async fn fetch(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    QueryParams(query): QueryParams<FetchQuery>,
) -> Response {
    private(redeem(&state, query))
}

/// Trades the sid once from whichever login flow issued it.
fn redeem(state: &AppState, query: FetchQuery) -> Result<Json<TokenResponse>, ApiError> {
    if state.password_login.is_none() && state.dev_login.is_none() {
        return Err(not_enabled());
    }
    let sid = query
        .sid
        .ok_or_else(|| bad_request("`sid` is required".to_owned()))?;
    let now = Instant::now();
    if let Some(password_login) = &state.password_login {
        match password_login.sids.redeem(&sid, now) {
            Ok(token) => {
                return Ok(Json(TokenResponse {
                    token: token.expose().to_owned(),
                }));
            }
            Err(SidExchangeError::SessionNotFound) => {}
            Err(other) => return Err(sid_exchange_error(other)),
        }
    }
    if let Some(dev_login) = &state.dev_login {
        let token = dev_login.redeem(&sid, now).map_err(sid_exchange_error)?;
        return Ok(Json(TokenResponse {
            token: token.expose().to_owned(),
        }));
    }
    Err(AuthError::SessionNotFound.into())
}

/// Builds the absolute `…/{version}/auth/fetch` base URL on the request's own
/// scheme and host (for CLI `type=token` `?url=` redirects).
pub(super) fn fetch_base_url(
    version: CoreApiVersion,
    scheme: Option<&ConnectionScheme>,
    headers: &HeaderMap,
    uri: &Uri,
    used_by: &'static str,
) -> Result<String, ApiError> {
    let host = request_host(headers, uri)?;
    let ConnectionScheme(scheme) =
        scheme.ok_or_else(|| ApiError::missing_layer(used_by, RequiredExtension::Connection))?;
    Ok(format!("{scheme}://{host}/{version}/auth/fetch"))
}

/// `answer` with the privacy headers every login and fetch response carries.
pub(super) fn private(answer: impl IntoResponse) -> Response {
    let mut response = answer.into_response();
    let headers = response.headers_mut();
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The dev login, when it is enabled; 404 otherwise.
fn enabled(state: &AppState) -> Result<&DevLogin, ApiError> {
    state.dev_login.as_ref().ok_or_else(not_enabled)
}

/// The one answer to a disabled dev login and to a missing or wrong
/// secret, so a caller learns nothing about which it was.
fn not_enabled() -> ApiError {
    ApiError::NotFound(NotFoundKind::DevLogin)
}

pub(super) fn sid_exchange_error(error: SidExchangeError) -> ApiError {
    match error {
        SidExchangeError::SessionNotFound => AuthError::SessionNotFound.into(),
        SidExchangeError::Poisoned => ApiError::internal(error.to_string()),
    }
}

pub(super) fn bad_request(description: String) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description,
    }
}

#[cfg(test)]
mod tests {
    use liberty_auth::LoginSecret;

    use super::{DEV_LOGIN_PATH, DEV_LOGIN_SECRET_PATH, DEV_PROVIDER, dev_login_path};

    #[test]
    fn the_login_paths_end_in_the_provider_name() {
        assert_eq!(
            DEV_LOGIN_PATH.rsplit_once('/').map(|(_, name)| name),
            Some(DEV_PROVIDER)
        );
        assert_eq!(
            DEV_LOGIN_SECRET_PATH.strip_suffix("/{secret}"),
            Some(DEV_LOGIN_PATH)
        );
    }

    #[test]
    fn the_printed_path_is_the_provider_path_plus_the_secret() {
        let secret = LoginSecret::generate();
        let path = dev_login_path(&secret);
        assert_eq!(
            path,
            format!("/v1/auth/login/liberty-dev/{}", secret.expose())
        );
    }
}
