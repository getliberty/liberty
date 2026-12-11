//! The caller's identity, authenticated once for the project the request
//! resolved to.
//!
//! **Security (human review):** the authenticator receives the resolved
//! project (`<projectId>.<host>` or `X-Sanity-Project-ID` on the global
//! host; for `/projects/{project}/…` the path's project, which a project
//! host requires to be its own), so a token issued
//! for one project is never accepted for another. Only the `Authorization`
//! header is read: cookies are never credentials, so a cross-origin simple
//! request (which CORS does not stop) carries none.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use http::HeaderMap;
use http::request::Parts;
use liberty_auth::{AuthError, Credentials, Identity, MalformedAuthorization, User};
use liberty_core::ProjectId;

use crate::error::ApiError;
use crate::extract::scope::{CheckedProject, Host, ProjectHost, ProjectPath};
use crate::state::AppState;

/// Who the request acts as. Rejects invalid tokens (401 `SIO-401-ANF`) and
/// malformed `Authorization` headers (400); no header is anonymous.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestIdentity(pub Identity);

/// An [`Identity`] already authenticated by `framework::auth_rules` for this
/// request's resolved project, cached in request extensions so extractors
/// reuse it without running the authenticator twice.
#[derive(Debug, Clone)]
pub(crate) struct CheckedIdentity(Identity);

impl CheckedIdentity {
    pub(crate) fn from_rule(identity: Identity) -> Self {
        Self(identity)
    }
}

impl FromRequestParts<Arc<AppState>> for RequestIdentity {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        if let Some(CheckedIdentity(identity)) = parts.extensions.get::<CheckedIdentity>() {
            return Ok(Self(identity.clone()));
        }
        identify(parts, state).await
    }
}

impl RequestIdentity {
    /// The signed-in user; anonymous requests get 401 `SIO-401-ANF`, as
    /// Sanity answers endpoints that need a session.
    pub fn user(&self) -> Result<&User, ApiError> {
        self.0
            .user
            .as_ref()
            .ok_or(ApiError::from(AuthError::SessionNotFound))
    }
}

/// A request on a project host (`<projectId>.<apiHost>`): that project and
/// the caller authenticated for it. Credentials are checked first, then
/// the host ([`ProjectHost`]: the global host is
/// [`ApiError::ProjectRequired`]). The same endpoint addressed through a
/// `/projects/{project}/…` path takes [`ProjectCaller`]; handlers serving
/// both are generic over `Into<ProjectCaller>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostCaller(ProjectCaller);

impl FromRequestParts<Arc<AppState>> for HostCaller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let identity = RequestIdentity::from_request_parts(parts, state).await?;
        let ProjectHost(project) = ProjectHost::from_request_parts(parts, state).await?;
        Ok(Self(ProjectCaller { project, identity }))
    }
}

/// How a handler that serves both paths finds its [`ProjectCaller`]: through
/// the host ([`HostCaller`]) or the `{project}` segment ([`ProjectCaller`]).
/// Implemented for every such extractor; handlers and routes bound on it.
pub(crate) trait ProjectCallerSource:
    FromRequestParts<Arc<AppState>, Rejection = ApiError> + Into<ProjectCaller> + Send + 'static
{
}

impl<C> ProjectCallerSource for C where
    C: FromRequestParts<Arc<AppState>, Rejection = ApiError> + Into<ProjectCaller> + Send + 'static
{
}

impl From<HostCaller> for ProjectCaller {
    fn from(HostCaller(caller): HostCaller) -> Self {
        caller
    }
}

/// A `/projects/{project}/…` request: the project the path names (on a
/// project host always the host's own; see [`ProjectPath`]), and the
/// caller authenticated **for that project**, so a token is only accepted
/// for the project it addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectCaller {
    /// The project of the path.
    pub project: ProjectId,
    /// Who the request acts as in it.
    pub identity: RequestIdentity,
}

impl FromRequestParts<Arc<AppState>> for ProjectCaller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let ProjectPath(project) = ProjectPath::from_request_parts(parts, state).await?;
        let identity =
            if let Some(CheckedIdentity(identity)) = parts.extensions.get::<CheckedIdentity>() {
                RequestIdentity(identity.clone())
            } else {
                authenticate(parts, state, Some(&project)).await?
            };
        Ok(Self { project, identity })
    }
}

/// Authenticates `parts` for the route's resolved project (`CheckedProject`
/// when the route has `{project}`, else the host project if any). Called once
/// by `framework::auth_rules`.
pub(crate) async fn authenticate_parts(
    parts: &Parts,
    state: &AppState,
) -> Result<Identity, ApiError> {
    let project = request_project(parts)?;
    Ok(authenticate(parts, state, project).await?.0)
}

/// The project a request's credentials are checked for: the `{project}`
/// segment the same-project rule checked, else the host's project (`None`
/// on the global host).
pub(crate) fn request_project(parts: &Parts) -> Result<Option<&ProjectId>, ApiError> {
    if let Some(checked) = parts.extensions.get::<CheckedProject>() {
        return Ok(Some(checked.project()));
    }
    Ok(Host::from_parts(parts)?.project())
}

/// Authenticates for the project the host resolved to.
async fn identify(parts: &Parts, state: &AppState) -> Result<RequestIdentity, ApiError> {
    let project = Host::from_parts(parts)?.project();
    authenticate(parts, state, project).await
}

/// The identity the request's credentials prove for `project`.
async fn authenticate(
    parts: &Parts,
    state: &AppState,
    project: Option<&ProjectId>,
) -> Result<RequestIdentity, ApiError> {
    let credentials = credentials(&parts.headers)?;
    Ok(RequestIdentity(
        state.auth.authenticate(project, &credentials).await?,
    ))
}

/// The `Authorization` header as credentials, parsed by auth's one strict
/// parser ([`Credentials::from_headers`], shared with MCP). Any value but
/// one `Bearer <token>` is rejected here (400), before an authenticator
/// runs, so no authenticator can treat it as anonymous, and neither can a
/// second `Authorization` header let a proxy in front authorize one
/// credential while the server acts on the other (security: human review).
pub(crate) fn credentials(headers: &HeaderMap) -> Result<Credentials, ApiError> {
    Credentials::from_headers(headers)
        .map_err(|MalformedAuthorization| ApiError::MalformedAuthorization)
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;
    use http::header::AUTHORIZATION;

    use super::*;

    /// The parser's rules are tested where it lives (`liberty_auth`
    /// `credentials.rs`); here, only that each outcome maps as before:
    /// a malformed or repeated header is a 400, never anonymous.
    #[test]
    fn credentials_map_malformed_headers_to_400() {
        assert_eq!(credentials(&HeaderMap::new()), Ok(Credentials::Anonymous));
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer abc"));
        assert_eq!(credentials(&headers), Ok(Credentials::Bearer("abc".into())));
        headers.append(AUTHORIZATION, HeaderValue::from_static("Bearer abc"));
        assert_eq!(credentials(&headers), Err(ApiError::MalformedAuthorization));
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(credentials(&headers), Err(ApiError::MalformedAuthorization));
    }
}
