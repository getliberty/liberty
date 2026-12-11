//! How a refused management call answers over HTTP: the one mapping of
//! [`liberty_manage::Error`] onto [`ApiError`] for each admission, and
//! the per-route [`Answers`] a Sanity route keeps its established wire
//! answers with.

use liberty_auth::{AccessDenied, AuthError, ProjectPermission};
use liberty_manage::{Error, Missing, ProjectCallerError, ResolveError, TargetLevel};

use super::route::Admission;
use crate::error::{ApiError, NotFoundKind};
use crate::extract::validation;

/// A route's own answers to a refused command: the wire answers its
/// clients have always seen (oracle fixtures, recorded behaviour). What it
/// leaves (`Err`) gets its admission's answer.
pub(crate) trait Answers {
    /// `error` as this route answers it, or `error` back.
    fn answer(&self, error: Error) -> Result<ApiError, Error>;
}

/// No answers of its own: every refusal gets its admission's answer.
pub(crate) struct AdmissionAnswers;

impl Answers for AdmissionAnswers {
    fn answer(&self, error: Error) -> Result<ApiError, Error> {
        Err(error)
    }
}

/// `error` as `admission` answers it.
pub(super) fn admission_error(admission: Admission, error: Error) -> ApiError {
    match admission {
        Admission::Bearer => command_error(error),
        Admission::Project(permission) => project_error(permission, error),
    }
}

/// A Sanity route's refusals, as its data-plane admission answers them:
/// a missing grant is the 403 the admission gives (the pipeline holds the
/// same roles to the same permission, so it refuses only what admission
/// let through by mistake), a missing project is `SIO-404-PNF`.
fn project_error(permission: ProjectPermission, error: Error) -> ApiError {
    match error {
        Error::Forbidden { .. } | Error::AboveRoleCeiling { .. } => {
            AccessDenied::MissingInProject(permission).into()
        }
        Error::NotFound(Missing::Target(TargetLevel::Project)) => ApiError::ProjectNotFound,
        other => command_error(other),
    }
}

/// A data-plane identity that cannot act as a management caller.
pub(super) fn project_caller_error(error: ProjectCallerError) -> ApiError {
    match error {
        ProjectCallerError::Anonymous => AuthError::SessionNotFound.into(),
        ProjectCallerError::Memberships(error) => command_error(error),
        other @ ProjectCallerError::Principal(_) => ApiError::internal(other.to_string()),
    }
}

pub(super) fn resolve_error(error: ResolveError) -> ApiError {
    match error {
        ResolveError::Unauthenticated | ResolveError::InsufficientScope => {
            AuthError::SessionNotFound.into()
        }
        ResolveError::Busy => AuthError::Busy.into(),
        ResolveError::Store(error) => error.into(),
        ResolveError::Clock(error) => error.into(),
        ResolveError::Memberships(error) => command_error(error),
    }
}

pub(super) fn command_error(error: Error) -> ApiError {
    match error {
        Error::RateLimited { retry_after } => ApiError::ManagementThrottled { retry_after },
        Error::Store(error) => error.into(),
        Error::Invalid(error) => validation(error.to_string()),
        Error::Conflict(conflict) => ApiError::ManagementConflict(conflict),
        error @ Error::NotAnApiToken => ApiError::ManagementForbidden(error.to_string()),
        error @ Error::TooManyPending { .. } => {
            ApiError::ManagementQuotaExceeded(error.to_string())
        }
        // The caller passed the command's grant check: naming a role the
        // project lacks is a bad request, not a hidden tenant. Without a
        // key file, the same call without a webhook secret or headers
        // succeeds: the message says what to leave out.
        error @ (Error::NotFound(Missing::Role) | Error::KeysUnavailable) => {
            validation(error.to_string())
        }
        // A refusal reveals no more than an absent resource (as the console).
        Error::NotFound(_) | Error::Forbidden { .. } | Error::AboveRoleCeiling { .. } => {
            ApiError::NotFound(NotFoundKind::Route)
        }
        Error::Timeout => ApiError::StatementTimeout,
        Error::Unavailable => ApiError::Overloaded(None),
        other => ApiError::internal(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse as _;
    use std::time::Duration;

    #[test]
    fn conflicts_are_409_and_ceiling_and_unknown_roles_mask_nothing_more() {
        use liberty_manage::Conflict;

        let conflict = command_error(Error::Conflict(Conflict::PendingInvitation));
        assert_eq!(conflict.status(), http::StatusCode::CONFLICT);
        assert!(conflict.to_string().contains("pending invitation"));
        let above = command_error(Error::AboveRoleCeiling {
            role: "administrator".to_owned(),
        });
        assert_eq!(above.status(), http::StatusCode::NOT_FOUND);
        let role = command_error(Error::NotFound(Missing::Role));
        assert_eq!(role.status(), http::StatusCode::BAD_REQUEST);
    }

    #[test]
    fn management_quota_uses_its_own_message_and_preserves_retry_after() {
        let error = command_error(Error::RateLimited {
            retry_after: Duration::from_secs(8),
        });
        assert!(error.to_string().contains("management"));
        let response = error.into_response();
        assert_eq!(response.status(), http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[http::header::RETRY_AFTER], "8");
    }
}
