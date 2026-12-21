//! Shared authentication, project membership, dataset read-access, and live
//! revocation wiring for Studio live presence WebSocket connections. Human review: auth.

use http::{HeaderMap, HeaderValue, header::AUTHORIZATION};
use liberty_auth::{
    AccessDenied, AuthError, Credentials, Identity, MalformedAuthorization, authorize_member,
};
use liberty_core::DatasetScope;
use liberty_store::StoreError;
use liberty_wire::presence::{close_code, rpc_code};

use crate::admission::PageSlotBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::framework::{GrantLookup, ResolvedReadAccess};
use crate::routes::data::listen::Reauthorize;
use crate::state::AppState;

/// Verified identity and live revocation watcher for an authenticated socket.
pub(super) struct Authorized {
    pub(super) user_id: String,
    pub(super) reauthorize: Option<Reauthorize>,
}

/// Typed refusal from presence socket authentication / authorization.
#[derive(Debug)]
pub(super) enum AuthRefusal {
    Malformed,
    Unauthorized,
    Forbidden,
    NotFound(DatasetScope),
    Overloaded,
    Internal(String),
}

impl From<AuthError> for AuthRefusal {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::SessionNotFound => Self::Unauthorized,
            AuthError::Busy => Self::Overloaded,
            other @ (AuthError::Lookup(_) | AuthError::Clock(_)) => {
                Self::Internal(other.to_string())
            }
        }
    }
}

impl AuthRefusal {
    /// Converts a pre-upgrade refusal into the standard HTTP [`ApiError`].
    pub(super) fn into_api_error(self) -> ApiError {
        match self {
            Self::Malformed => ApiError::MalformedAuthorization,
            Self::Unauthorized => ApiError::from(AuthError::SessionNotFound),
            Self::Forbidden => ApiError::PermissionDenied(
                "You do not have permission to access live presence on this dataset".to_owned(),
            ),
            Self::NotFound(scope) => ApiError::DatasetNotFound(scope),
            Self::Overloaded => ApiError::Overloaded(Some(crate::admission::GateKind::DbPool)),
            Self::Internal(message) => ApiError::internal(message),
        }
    }

    /// Maps an in-band `authorization` RPC refusal to `(rpc_code, ws_close_code, message)`.
    pub(super) fn rpc_and_close(&self) -> (i32, u16, &'static str) {
        match self {
            Self::Malformed => (
                rpc_code::INVALID_PARAMS,
                close_code::BAD_REQUEST,
                "Malformed authorization header",
            ),
            Self::Unauthorized | Self::Forbidden => (
                rpc_code::UNAUTHORIZED,
                close_code::UNAUTHORIZED,
                "Unauthorized",
            ),
            Self::NotFound(_) => (
                rpc_code::NOT_FOUND,
                close_code::NOT_FOUND,
                "Dataset not found",
            ),
            Self::Overloaded => (-32603, 1013, "Server overloaded"),
            Self::Internal(_) => (-32603, 1011, "Internal error"),
        }
    }
}

/// Parses the `authorization` RPC parameter via the exact same RFC 9110
/// `Authorization: Bearer <token>` parser used by every HTTP endpoint.
pub(super) fn parse_authorization(value: &str) -> Result<Credentials, AuthRefusal> {
    let header = match HeaderValue::from_str(value) {
        Ok(header) => header,
        Err(error) => {
            tracing::debug!(%error, "invalid authorization RPC header value");
            return Err(AuthRefusal::Malformed);
        }
    };
    let mut headers = HeaderMap::with_capacity(1);
    headers.insert(AUTHORIZATION, header);
    match Credentials::from_headers(&headers) {
        Ok(creds @ Credentials::Bearer(_)) => Ok(creds),
        Ok(Credentials::Anonymous) | Err(MalformedAuthorization) => Err(AuthRefusal::Malformed),
    }
}

/// Authenticates `creds` for `scope.project` and verifies membership, dataset
/// existence, and dataset read access under a bounded [`StoreSlot`].
pub(super) async fn authorize_credentials(
    state: &AppState,
    scope: &DatasetScope,
    budget: &PageSlotBudget,
    creds: Credentials,
) -> Result<Authorized, AuthRefusal> {
    let slot = StoreSlot::take_for_page(budget)
        .await
        .map_err(|err| match err {
            ApiError::Overloaded(_) | ApiError::Timeout { .. } => AuthRefusal::Overloaded,
            other => AuthRefusal::Internal(other.to_string()),
        })?;
    let identity = state
        .auth
        .authenticate(Some(&scope.project), &creds)
        .await
        .map_err(AuthRefusal::from)?;
    authorize_identity(state, scope, creds, identity, &slot).await
}

/// Verifies membership, dataset existence, dataset read access, and attaches
/// the shared [`Reauthorize`] watcher for an already-authenticated `identity`.
/// Callers must hold a [`StoreSlot`] to bound DB pool usage.
pub(super) async fn authorize_identity(
    state: &AppState,
    scope: &DatasetScope,
    creds: Credentials,
    identity: Identity,
    _store: &StoreSlot,
) -> Result<Authorized, AuthRefusal> {
    authorize_member(&identity, Some(&scope.project)).map_err(|denied| match denied {
        AccessDenied::Anonymous => AuthRefusal::Unauthorized,
        AccessDenied::NoRole | AccessDenied::Missing(_) | AccessDenied::MissingInProject(_) => {
            AuthRefusal::Forbidden
        }
    })?;
    let user_id = identity
        .user
        .as_ref()
        .ok_or(AuthRefusal::Unauthorized)?
        .id()
        .to_owned();
    let dataset = state.store.dataset(scope).await.map_err(|err| match err {
        StoreError::DatasetNotFound(_) | StoreError::ProjectNotFound => {
            AuthRefusal::NotFound(scope.clone())
        }
        other => AuthRefusal::Internal(other.to_string()),
    })?;
    let resolved =
        ResolvedReadAccess::resolve(GrantLookup::Reserved(&state.grants), scope, &identity)
            .await
            .map_err(|err| AuthRefusal::Internal(err.to_string()))?;
    if resolved.for_acl(dataset.acl_mode).allows_nothing() {
        return Err(AuthRefusal::Forbidden);
    }
    let reauthorize =
        Reauthorize::follow_credentials(state, Some(&scope.project), creds, &identity)
            .await
            .map_err(|err| AuthRefusal::Internal(err.to_string()))?;
    Ok(Authorized {
        user_id,
        reauthorize,
    })
}

#[cfg(test)]
mod tests {
    use super::{AuthError, AuthRefusal};

    /// A full authenticator is a wait, not a fault: the client backs off
    /// and reconnects (1013) instead of reporting an error (1011).
    #[test]
    fn a_busy_authenticator_asks_the_client_to_try_again_later() {
        let refusal = AuthRefusal::from(AuthError::Busy);
        assert!(matches!(refusal, AuthRefusal::Overloaded), "{refusal:?}");
        assert_eq!(refusal.rpc_and_close().1, 1013);
    }
}
