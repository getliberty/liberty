//! The mappings of `liberty-auth`'s failures onto [`ApiError`]: a
//! credential that does not authenticate ([`AuthError`]) and a refused
//! access check ([`AccessDenied`]), one exhaustive `match` each.

use liberty_auth::{AccessDenied, AuthError};
use liberty_core::insufficient_permissions;
use liberty_wire::error::codes::SanityErrorCode;

use super::kind::ApiError;

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::SessionNotFound => Self::Unauthorized {
                message: error.to_string(),
                error_code: Some(SanityErrorCode::SessionNotFound),
            },
            // The store's own answer: 503 when it is unreachable or
            // overloaded, never a 401 that would sign the client out.
            AuthError::Lookup(store) => store.into(),
            AuthError::Clock(clock) => clock.into(),
            AuthError::Busy => Self::Overloaded(None),
        }
    }
}

/// The one mapping of a refused access check: an anonymous caller gets 401
/// `SIO-401-ANF` (sign in first); a signed-in one without access (a
/// stranger to the project, or a role without the permission) 403, the
/// status the hosted service gives a signed-in caller without access.
impl From<AccessDenied> for ApiError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::Anonymous => AuthError::SessionNotFound.into(),
            AccessDenied::NoRole | AccessDenied::Missing(_) | AccessDenied::MissingInProject(_) => {
                Self::PermissionDenied(insufficient_permissions(denied))
            }
        }
    }
}
