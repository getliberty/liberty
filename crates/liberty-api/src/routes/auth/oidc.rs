//! Linked Studio sign-in. Both top-level navigations use the registered
//! HTTPS origin so the browser binding never needs a domain cookie.
//! Human review required for origin, identity and session boundaries.

use std::{sync::Arc, time::Instant};

use axum::extract::{Query, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use http::{
    HeaderValue, StatusCode,
    header::{LOCATION, SET_COOKIE},
    uri::Scheme,
};
use liberty_auth::{LoginError, LoginRedirect, OidcError, OidcProvider};
use liberty_core::{ApiVersion as Version, ProjectId};
use liberty_wire::control::auth::{AuthProvider, LoginQuery};
use serde::Deserialize;

use super::redirect::{LoginHost, query_redirect};
use super::{login, password};
use crate::error::{ApiError, NotFoundKind};
use crate::extract::{ApiVersion, ProjectPath, QueryParams, cookie};
use crate::framework::{Scope, or_not_implemented};
use crate::host::{HostTarget, request_host};
use crate::serve::transport::ConnectionScheme;
use crate::state::{AppState, PasswordLogin};

pub(super) const START_PATH: &str = "/{version}/auth/login/oidc/{project}";
pub(super) const CALLBACK_PATH: &str = "/{version}/auth/callback/oidc";
const COOKIE: &str = "__Host-liberty-oidc";

/// Fixed path for the redirect URI registered with the identity provider.
pub fn oidc_callback_path() -> String {
    CALLBACK_PATH.replace("{version}", &Version::V1.to_string())
}

pub(super) fn advertised(state: &AppState, request: &Request) -> Option<AuthProvider> {
    let provider = state.password_login.as_ref()?.oidc.as_ref()?;
    let HostTarget::Project(project) = request.extensions().get::<HostTarget>()? else {
        return None;
    };
    let path = START_PATH
        .replace("{version}", &Version::V1.to_string())
        .replace("{project}", project.as_str());
    Some(AuthProvider {
        name: "oidc".to_owned(),
        title: "OpenID Connect".to_owned(),
        url: format!(
            "{}{path}",
            provider.callback().origin().ascii_serialization()
        ),
    })
}

pub(super) fn start_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(start), Scope::Versioned)
}
pub(super) fn callback_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(callback), Scope::Versioned)
}

fn enabled<'a>(
    state: &'a AppState,
    request: &Request,
) -> Result<(&'a PasswordLogin, &'a OidcProvider), ApiError> {
    let missing = || ApiError::NotFound(NotFoundKind::Route);
    let login = state.password_login.as_ref().ok_or_else(missing)?;
    let provider = login.oidc.as_deref().ok_or_else(missing)?;
    let scheme = request.extensions().get::<ConnectionScheme>();
    let host = request_host(request.headers(), request.uri())?;
    let callback = provider.callback();
    // URL canonicalization omits the default HTTPS port. Keep every other port exact.
    let authority = if callback.port().is_none() {
        host.strip_suffix(":443").unwrap_or(host)
    } else {
        host
    };
    if !matches!(
        request.extensions().get::<HostTarget>(),
        Some(HostTarget::Global)
    ) || !scheme.is_some_and(|s| s.0 == Scheme::HTTPS)
        || !authority.eq_ignore_ascii_case(callback.authority())
    {
        return Err(missing());
    }
    Ok((login, provider))
}

fn binding_name(tag: &str) -> String {
    format!("{COOKIE}-{tag}")
}

fn binding_header(name: &str, value: &str, age: u64) -> Result<HeaderValue, ApiError> {
    let mut header = HeaderValue::try_from(format!(
        "{name}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={age}"
    ))
    .map_err(|error| ApiError::internal(error.to_string()))?;
    header.set_sensitive(true);
    Ok(header)
}

async fn start(
    _: ApiVersion,
    ProjectPath(project): ProjectPath,
    State(state): State<Arc<AppState>>,
    QueryParams(query): QueryParams<LoginQuery>,
    request: Request,
) -> Response {
    login::private(begin(&state, project, &query, request).await)
}

/// Takes the request by value: a borrowed one would be held across the
/// redirect check's await, and a request body is not `Sync`.
async fn begin(
    state: &AppState,
    project: ProjectId,
    query: &LoginQuery,
    request: Request,
) -> Result<Response, ApiError> {
    let (_, provider) = enabled(state, &request)?;
    drop(request);
    if query
        .project_id
        .as_deref()
        .is_some_and(|id| id != project.as_str())
    {
        return Err(login::bad_request(
            "project does not match login path".into(),
        ));
    }
    let redirect = query_redirect(state, LoginHost::Named(&project), query)
        .await?
        .redirect;
    if !matches!(redirect, LoginRedirect::Fragment { .. }) {
        return Err(login::bad_request("expected a Studio login".into()));
    }
    let attempt = provider
        .start(project, redirect, Instant::now())
        .map_err(refusal)?;
    let mut location = HeaderValue::try_from(attempt.location())
        .map_err(|error| ApiError::internal(error.to_string()))?;
    location.set_sensitive(true);
    let binding = binding_header(
        &binding_name(attempt.binding_tag()),
        attempt.binding(),
        provider.ttl().as_secs(),
    )?;
    Ok((
        StatusCode::SEE_OTHER,
        [(LOCATION, location), (SET_COOKIE, binding)],
    )
        .into_response())
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
}

async fn callback(
    ApiVersion(version): ApiVersion,
    State(state): State<Arc<AppState>>,
    request: Request,
) -> Response {
    login::private(redeem(&state, version, request).await)
}

async fn redeem(
    state: &AppState,
    version: Version,
    request: Request,
) -> Result<Response, ApiError> {
    let (login, provider) = enabled(state, &request)?;
    if request.uri().path() != provider.callback().path() {
        return Err(ApiError::NotFound(NotFoundKind::Route));
    }
    // Query rejection bodies can carry submitted values. Never render them.
    let Ok(Query(query)) = Query::<Callback>::try_from_uri(request.uri()) else {
        return Err(refusal(OidcError::Denied));
    };
    let name = binding_name(&liberty_auth::oidc_attempt_tag(&query.state));
    let Ok(Some(binding)) = cookie(request.headers(), &name) else {
        return Err(refusal(OidcError::Denied));
    };
    let fetch = login::fetch_base_url(
        version,
        request.extensions().get(),
        request.headers(),
        request.uri(),
        "GET /auth/callback/oidc",
    )?;
    let code = query.code.filter(|_| query.error.is_none());
    let proof = provider
        .complete(&query.state, binding, code, Instant::now())
        .await
        .map_err(refusal)?;
    if !state.cors.lists(proof.redirect.origin(), &proof.project) {
        return Err(refusal(OidcError::Denied));
    }
    let session = login
        .passwords
        .login_linked(&state.store, &proof.identity, &proof.project)
        .await
        .map_err(|error| match error {
            LoginError::InvalidCredentials => refusal(OidcError::Denied),
            other => password::login_error(other),
        })?;
    let mut response = login::issue_session(login, session, &proof.redirect, &fetch)?;
    response
        .headers_mut()
        .insert(SET_COOKIE, binding_header(&name, "", 0)?);
    Ok(response)
}

fn refusal(error: OidcError) -> ApiError {
    match error {
        OidcError::Denied => ApiError::Unauthorized {
            message: error.to_string(),
            error_code: None,
        },
        OidcError::Unavailable => ApiError::Overloaded(None),
    }
}
