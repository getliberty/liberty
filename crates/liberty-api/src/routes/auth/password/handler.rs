//! `POST /v{v}/auth/login/password` orchestration and single-use `sid`
//! issuance. Human review: auth.

use std::sync::Arc;

use axum::Extension;
use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use http::{HeaderMap, StatusCode, Uri};
use liberty_core::{ApiVersion as CoreApiVersion, ProjectId};
use liberty_wire::control::auth::LoginQuery;

use super::page::{self, check_sec_fetch_site, parse_submission};
use super::verify::login_error;
use crate::admission::peer::Peer;
use crate::error::{ApiError, BadRequestKind, NotFoundKind, RequiredExtension};
use crate::extract::{ApiVersion, BodyBytes, Host, QueryParams};
use crate::framework::{Scope, or_not_implemented};
use crate::routes::auth::login::{fetch_base_url, issue_session, private};
use crate::routes::auth::redirect::{LoginHost, login_redirect};
use crate::serve::transport::ConnectionScheme;
use crate::state::AppState;

/// The password login provider's name in `/auth/providers`.
pub const PASSWORD_PROVIDER: &str = "password";

/// The password login route path (serves both `GET` HTML form and `POST` submit).
pub(in crate::routes::auth) const PASSWORD_LOGIN_PATH: &str = "/{version}/auth/login/password";

pub(in crate::routes::auth) fn route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(page::page).post(submit), Scope::Versioned)
}

#[expect(
    clippy::too_many_arguments,
    reason = "axum handler extractors for version, state, host target, scheme, peer, query, headers, uri and body"
)]
async fn submit(
    ApiVersion(version): ApiVersion,
    State(state): State<Arc<AppState>>,
    Host(target): Host,
    scheme: Option<Extension<ConnectionScheme>>,
    peer: Option<Extension<Peer>>,
    QueryParams(query): QueryParams<LoginQuery>,
    headers: HeaderMap,
    uri: Uri,
    body: Result<BodyBytes, ApiError>,
) -> Response {
    let body = match body {
        Ok(BodyBytes(body)) => body,
        // Login also serves HTML forms. Preserve the plain-text Axum
        // response for an unreadable submission, including the 413.
        Err(ApiError::BadRequest {
            kind: BadRequestKind::HttpInvalidRequestBody { body_truncated },
            description,
        }) => {
            let status = if body_truncated {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            return private((status, description));
        }
        Err(error) => return private(error),
    };
    let outcome = handle_submit(
        &state,
        version,
        target.project(),
        scheme.as_deref(),
        peer.map(|Extension(p)| p),
        &query,
        &headers,
        &uri,
        &body,
    )
    .await;
    private(outcome)
}

#[expect(
    clippy::too_many_arguments,
    reason = "handler implementation taking extracted request parts"
)]
async fn handle_submit(
    state: &AppState,
    version: CoreApiVersion,
    host_project: Option<&ProjectId>,
    scheme: Option<&ConnectionScheme>,
    peer: Option<Peer>,
    query: &LoginQuery,
    headers: &HeaderMap,
    uri: &Uri,
    body: &[u8],
) -> Result<Response, ApiError> {
    let pw_login = state
        .password_login
        .as_ref()
        .ok_or(ApiError::NotFound(NotFoundKind::PasswordLogin))?;
    check_sec_fetch_site(headers)?;
    let mut submission = parse_submission(headers, body, query)?;
    let admitted = login_redirect(
        state,
        LoginHost::of(host_project),
        submission.form.origin.as_deref(),
        submission.form.login_type.as_deref(),
        submission.with_sid.as_deref(),
    )
    .await?;
    let fetch_base = fetch_base_url(version, scheme, headers, uri, "POST /auth/login/password")?;
    let client_ip = peer
        .ok_or_else(|| {
            ApiError::missing_layer("POST /auth/login/password", RequiredExtension::Connection)
        })?
        .ip();

    let session = pw_login
        .passwords
        .login(
            &state.store,
            client_ip,
            &submission.form.email,
            std::mem::take(&mut submission.form.password),
            admitted.session,
        )
        .await
        .map_err(login_error)?;
    issue_session(pw_login, session, &admitted.redirect, &fetch_base)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use http::{Method, Request};
    use liberty_auth::NoTokens;
    use liberty_testkit::{TEST_LIMITS, offline_state};
    use tower::ServiceExt as _;

    use super::*;
    use crate::host::HostTarget;

    #[tokio::test]
    async fn password_routes_require_a_resolved_host_before_provider_lookup() {
        let state = AppState::builder(offline_state().store().clone(), Arc::new(NoTokens))
            .limits(TEST_LIMITS)
            .build()
            .unwrap();
        // Mount the real routes without the host middleware. An explicit
        // global host still reaches the disabled provider.
        let router = Router::new()
            .route(PASSWORD_LOGIN_PATH, route())
            .with_state(Arc::new(state));
        let path = PASSWORD_LOGIN_PATH.replace("{version}", "v1");
        for method in [Method::GET, Method::POST] {
            let request = || Request::builder().method(method.clone()).uri(&path);
            let resolved = request()
                .extension(HostTarget::Global)
                .body(Body::empty())
                .unwrap();
            let missing = request().body(Body::empty()).unwrap();
            assert_eq!(
                router.clone().oneshot(resolved).await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                router.clone().oneshot(missing).await.unwrap().status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
        }
    }
}
