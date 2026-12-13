//! `GET /v{v}/auth/id`, `POST /v{v}/auth/logout` and `GET [/v{v}]/check/cors`. Both clients
//! build the CORS probe from their versioned base URL (`/v{v}/check/cors`); the bare path answers the same.
//!
//! **No cookie sessions (Q6 / SEC-5; human review: auth):** `/auth/id` reads
//! only the `Authorization: Bearer` credential via [`RequestIdentity`], never
//! cookies. For a valid Bearer credential it answers `{id}`, the caller's
//! `sanityUserId` (no `expiry`; fixture `auth`);
//! anonymous, cookie-only or invalid credentials stay 401 `SIO-401-ANF`.
//! `POST /auth/logout` revokes a Bearer session in PostgreSQL and invalidates
//! it from `SessionAuthenticator`'s cache immediately.
//!
//! **Security (human review):** `/check/cors` answers for the project the
//! request resolved to, with the CORS layer's own verdict
//! (`middleware::cors::decide`): the operator's origins and the project's
//! stored ones, `withCredentials` only for an origin allowed them. On the
//! global host it never answers `allowed: true` (a preflight there has no
//! project to consult; `tests/it/control/auth.rs` guards this).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};
use http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, ORIGIN};
use http::{HeaderMap, HeaderValue, StatusCode};
use liberty_auth::{Credentials, SessionToken};
use liberty_manage::cors::CorsDecision;
use liberty_store::StoreError;
use liberty_wire::control::auth::{AuthIdResponse, CorsCheckResponse, CorsCheckResult};

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, Host, RequestIdentity, credentials};
use crate::framework::{Scope, or_not_implemented};
use crate::host::HostTarget;
use crate::middleware::cors::decide;
use crate::state::AppState;

pub(super) fn id_route() -> MethodRouter<Arc<AppState>> {
    get(id)
}

pub(super) fn logout_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(post(logout), Scope::Versioned)
}

pub(super) fn check_cors_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(check_cors), Scope::Unscoped)
}

pub(super) fn check_cors_versioned_route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(check_cors_versioned), Scope::Versioned)
}

/// Proves the request's Bearer token for the host's project; anonymous
/// (cookies are never read) and refused tokens are 401 `SIO-401-ANF`. The
/// answer is the caller's `sanityUserId`, the value `/users/me` gives (both
/// read the user's `id`), and has no `expiry` (fixture `auth`).
async fn id(_: ApiVersion, identity: RequestIdentity) -> Result<Json<AuthIdResponse>, ApiError> {
    Ok(Json(AuthIdResponse {
        id: identity.user()?.id().to_owned(),
    }))
}

/// Revokes a Bearer session in PostgreSQL and evicts it from the node's
/// session cache; cookies are never read. Non-session Bearer tokens and
/// anonymous calls still answer 204 so Studio's double-logout succeeds.
async fn logout(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let creds = credentials(&headers)?;
    if let (Some(pw_login), Credentials::Bearer(token)) = (&state.password_login, creds) {
        let digest = SessionToken::new(token).sha256();
        let revoked = state
            .store
            .access()
            .sessions()
            .revoke_by_digest(&digest)
            .await?;
        pw_login.sessions.invalidate(&digest);
        if revoked {
            tracing::info!("bearer session revoked on logout");
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The verdict for the request's `Origin`. Every origin may read it
/// (`access-control-allow-origin: *`, no credentials): the check exists
/// to tell a Studio on a disallowed origin why its requests fail, and the
/// body says nothing beyond "allowed or not", "with credentials or not"
/// and "project exists or not". Studio's CORS screen polls it until the
/// origin is allowed with credentials (`corsCheck.ts`), so a `sanity cors
/// add` applies without a reload once the origin cache revalidates.
async fn check_cors(
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    Host(target): Host,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let decision = match &target {
        target @ HostTarget::Project(project) => {
            match state.store.catalog().project(project).await {
                Ok(_) => {}
                // `SIO-404-PNF`: Studio reports a missing project.
                Err(StoreError::ProjectNotFound) => {
                    return Ok(readable_by_any_origin(ApiError::ProjectNotFound));
                }
                Err(other) => return Err(other.into()),
            }
            match headers.get(ORIGIN) {
                Some(origin) => {
                    decide(&state.cors, &state.cors_origins, origin, Some(target)).await
                }
                None => CorsDecision::Deny,
            }
        }
        HostTarget::Global | HostTarget::Cdn => CorsDecision::Deny,
    };
    let result = match decision {
        CorsDecision::Allow { credentials } => CorsCheckResult {
            allowed: true,
            with_credentials: credentials,
        },
        CorsDecision::Deny => CorsCheckResult {
            allowed: false,
            with_credentials: false,
        },
    };
    let body = Json(CorsCheckResponse { result });
    // An allowed origin gets the CORS layer's own headers.
    Ok(if result.allowed {
        body.into_response()
    } else {
        readable_by_any_origin(body)
    })
}

/// [`check_cors`] under a valid `/v{v}` prefix.
async fn check_cors_versioned(
    _: ApiVersion,
    state: State<Arc<AppState>>,
    store: StoreSlot,
    target: Host,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    check_cors(state, store, target, headers).await
}

fn readable_by_any_origin(answer: impl IntoResponse) -> Response {
    let any = [(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"))];
    (any, answer).into_response()
}
