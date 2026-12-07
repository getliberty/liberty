//! Typed errors and shared row-decoding helpers for `liberty-store::access`
//! (`users`, `memberships`, `sessions`; M5 Task A1). Human review: auth.

use liberty_core::{EmailError, OrganizationId, ProjectId, RobotId, Timestamp, UserId};
use time::OffsetDateTime;

use crate::error::StoreError;

/// Typed outcome for access-control writes and validated lookups (`users`,
/// `memberships`, `sessions`).
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    /// The supplied e-mail address failed validation before touching PostgreSQL.
    #[error(transparent)]
    InvalidEmail(#[from] EmailError),
    /// Another user already owns that e-mail address (case-insensitively via
    /// `users_email_lower`).
    #[error("a user with that e-mail address already exists")]
    EmailExists,
    /// A user with this id already exists (`users_pkey`).
    #[error("user {0} already exists")]
    UserExists(UserId),
    /// Another binding already occupies this issuer for the account or subject.
    #[error("identity conflict: unlink the existing binding explicitly before replacement")]
    IdentityConflict,
    /// The exact user, issuer and subject are not linked.
    #[error("no matching identity link for this user")]
    IdentityNotFound,
    /// No eligible user with this id exists.
    #[error("user {0} not found")]
    UserNotFound(UserId),
    /// No role with `role_name` exists in `project` (or the project does not exist).
    #[error("role {role_name:?} not found in project {project}")]
    RoleNotFound {
        /// The addressed project.
        project: ProjectId,
        /// The missing role name.
        role_name: String,
    },
    /// The requested session expiry was not strictly after `created_at`.
    #[error("session expiry must be in the future")]
    InvalidSessionExpiry,
    /// A session with the same 32-byte token digest already exists.
    #[error("a session with that token digest already exists")]
    SessionDigestExists,
    /// A robot with this id already exists (`robots_pkey`).
    #[error("robot {0} already exists")]
    RobotExists(RobotId),
    /// No robot with this id exists.
    #[error("robot {0} not found")]
    RobotNotFound(RobotId),
    /// A robot with the same 32-byte token digest already exists.
    #[error("a robot with that token digest already exists")]
    RobotDigestExists,
    /// A robot membership must carry at least one role name.
    #[error("robot membership must include at least one role")]
    EmptyRobotRoles,
    /// A robot membership contained an empty role name.
    #[error("robot membership role name must not be empty")]
    EmptyRobotRoleName,
    /// A robot membership listed the same role name more than once.
    #[error("duplicate role {0:?} in robot membership")]
    DuplicateRobotRole(String),
    /// No organization with this id exists.
    #[error("organization {0} not found")]
    OrganizationNotFound(OrganizationId),
    /// No project with this id exists.
    #[error("project {0} not found")]
    ProjectNotFound(ProjectId),
    /// An underlying database or decoding failure.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for AccessError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(StoreError::from(error))
    }
}

/// Converts a stored `timestamptz` into [`Timestamp`]; out-of-range values
/// surface as [`StoreError::InvalidStoredValue`].
pub(crate) fn timestamp(column: &'static str, at: OffsetDateTime) -> Result<Timestamp, StoreError> {
    Timestamp::try_from(at).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: at.to_string(),
        reason: error.to_string(),
    })
}

/// Decodes the shared `(scope_id, user_id, created_at)` triple of a human
/// membership row (`public.memberships` or `public.organization_memberships`).
pub(in crate::access) fn decode_scoped_membership<T>(
    (scope_col, scope_raw): (&'static str, String),
    (user_col, user_raw): (&'static str, String),
    (at_col, at_raw): (&'static str, OffsetDateTime),
) -> Result<(T, UserId, Timestamp), StoreError>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    Ok((
        crate::catalog::decode(scope_col, scope_raw)?,
        crate::catalog::decode(user_col, user_raw)?,
        timestamp(at_col, at_raw)?,
    ))
}
