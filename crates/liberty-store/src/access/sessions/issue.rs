//! Insert a session and map store constraints to typed access errors.
//! Human review: session issuance.

use liberty_core::{ProjectId, Timestamp};

use crate::access::ExternalIdentity;

use super::{NewSession, SessionRow, Sessions, StoredSession};
use crate::access::error::AccessError;
use crate::sqlstate::{
    constraint_name, is_check_violation, is_foreign_key_violation, is_unique_violation,
};

impl Sessions<'_> {
    /// Stores a newly issued user-wide session using PostgreSQL 18
    /// `DEFAULT uuidv7()` for `session_id` and persisting only the 32-byte
    /// SHA-256 token digest.
    pub async fn create(&self, session: NewSession<'_>) -> Result<StoredSession, AccessError> {
        self.insert(session, None).await
    }

    /// As [`Self::create`], a session that authenticates on `project` only:
    /// one handed to an origin the project stores (decision
    /// `2026-12-18-session-admission-fix`). A missing project is
    /// [`AccessError::ProjectNotFound`].
    pub async fn create_bound_to(
        &self,
        session: NewSession<'_>,
        project: &ProjectId,
    ) -> Result<StoredSession, AccessError> {
        self.insert(session, Some(project)).await
    }

    async fn insert(
        &self,
        session: NewSession<'_>,
        project: Option<&ProjectId>,
    ) -> Result<StoredSession, AccessError> {
        let expires_at = session.expires_at.to_offset_date_time();
        let row = sqlx::query_as!(
            SessionRow,
            "INSERT INTO public.sessions (user_id, token_sha256, expires_at, bound_project_id)
             VALUES ($1, $2, $3, $4)
             RETURNING session_id, user_id, created_at, expires_at, revoked_at",
            session.user.as_str(),
            &session.token_sha256[..],
            expires_at,
            project.map(ProjectId::as_str),
        )
        .fetch_one(self.pool)
        .await
        .map_err(|error| {
            let constraint = constraint_name(&error);
            match (is_foreign_key_violation(&error), project) {
                (true, _) if constraint == Some("sessions_user_id_fkey") => {
                    AccessError::UserNotFound(session.user.clone())
                }
                (true, Some(project)) if constraint == Some("sessions_bound_project_id_fkey") => {
                    AccessError::ProjectNotFound(project.clone())
                }
                _ => map_create_error(error),
            }
        })?;
        Ok(StoredSession::try_from(row)?)
    }

    /// Issue only to the active linked user with a direct membership.
    /// The caller must verify the issuer and subject before calling.
    /// The shared locks order issuance against disable, unlink and removal
    /// through the insert. A missing admission row always returns `None`.
    pub async fn create_linked(
        &self,
        identity: &ExternalIdentity,
        project: &ProjectId,
        token_sha256: &[u8; 32],
        expires_at: Timestamp,
    ) -> Result<Option<StoredSession>, AccessError> {
        let (issuer, subject) = identity.parts();
        let row = sqlx::query_as!(
            SessionRow,
            "INSERT INTO public.sessions (user_id, token_sha256, expires_at)
             SELECT u.user_id, $4, $5
             FROM public.users u
             JOIN public.user_identities i USING (user_id)
             JOIN public.memberships m USING (user_id)
             WHERE i.issuer = $1 AND i.subject = $2
               AND m.project_id = $3 AND u.disabled_at IS NULL
             FOR SHARE OF u, i, m
             RETURNING session_id, user_id, created_at, expires_at, revoked_at",
            issuer,
            subject,
            project.as_str(),
            &token_sha256[..],
            expires_at.to_offset_date_time(),
        )
        .fetch_optional(self.pool)
        .await
        .map_err(map_create_error)?;
        Ok(row.map(StoredSession::try_from).transpose()?)
    }
}

fn map_create_error(error: sqlx::Error) -> AccessError {
    let constraint = constraint_name(&error);
    if is_unique_violation(&error) && constraint == Some("sessions_token_sha256_key") {
        return AccessError::SessionDigestExists;
    }
    if is_check_violation(&error) && constraint == Some("sessions_check") {
        return AccessError::InvalidSessionExpiry;
    }
    AccessError::from(error)
}
