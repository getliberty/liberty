//! Bearer sessions (`public.sessions`, migration `0013_access.sql`; M5 Task A1).
//! Only the SHA-256 digest of each 256-bit random session token is stored.
//! Human review: auth.
//! - `issue`: session insertion and its typed errors.
//! - `management`: audited revocation of a user’s sessions.

mod issue;
mod management;

pub(super) use management::revoke_others;

use std::fmt;

use crate::pool::{MapQueryExt as _, ScalarQueryExt as _, TrackedPool};
use liberty_core::{ProjectId, REDACTED, Timestamp, UserId};
use time::OffsetDateTime;
use uuid::Uuid;

use super::error::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;

/// Session operations on [`AccessCatalog::sessions`](super::AccessCatalog::sessions).
#[derive(Debug, Clone, Copy)]
pub struct Sessions<'c> {
    pool: &'c TrackedPool,
}

/// A stored session from `public.sessions`, without its token digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSession {
    /// Session row id (`sessions.session_id`, `UUIDv7`).
    pub id: Uuid,
    /// User the session authenticates.
    pub user: UserId,
    /// When the session was issued.
    pub created_at: Timestamp,
    /// When the session expires.
    pub expires_at: Timestamp,
    /// When the session was revoked, if revoked.
    pub revoked_at: Option<Timestamp>,
}

/// Result of the single-query hot-path lookup [`Sessions::find_active_by_digest`]:
/// an unrevoked, unexpired session belonging to a non-disabled user, plus the
/// user's membership role on the requested project (if a project was supplied
/// and the user is a member of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSession {
    /// Session row id (`sessions.session_id`, `UUIDv7`).
    pub session_id: Uuid,
    /// User the session authenticates.
    pub user_id: UserId,
    /// User e-mail address (`users.email`).
    pub email: String,
    /// User display name (`users.name`).
    pub name: String,
    /// When the session was issued.
    pub created_at: Timestamp,
    /// When the session expires.
    pub expires_at: Timestamp,
    /// The user's role in the queried project, or `None` when no project was
    /// queried or the user is not a member of that project.
    pub role_name: Option<String>,
}

/// Input to store a newly issued session in `public.sessions`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NewSession<'a> {
    /// User the session authenticates.
    pub user: &'a UserId,
    /// SHA-256 digest of the raw 256-bit session token.
    pub token_sha256: &'a [u8; 32],
    /// Expiry instant (must exceed `created_at`).
    pub expires_at: Timestamp,
}

/// Never prints the token digest.
impl fmt::Debug for NewSession<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSession")
            .field("user", &self.user)
            .field("token_sha256", &REDACTED)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

struct SessionRow {
    session_id: Uuid,
    user_id: String,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    revoked_at: Option<OffsetDateTime>,
}

impl TryFrom<SessionRow> for StoredSession {
    type Error = StoreError;

    fn try_from(row: SessionRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.session_id,
            user: decode("sessions.user_id", row.user_id)?,
            created_at: timestamp("sessions.created_at", row.created_at)?,
            expires_at: timestamp("sessions.expires_at", row.expires_at)?,
            revoked_at: row
                .revoked_at
                .map(|at| timestamp("sessions.revoked_at", at))
                .transpose()?,
        })
    }
}

impl<'c> Sessions<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Finds any session row by its token's SHA-256 digest (`sessions_token_sha256_key`),
    /// including expired or revoked rows.
    pub async fn find_by_digest(
        &self,
        sha256: &[u8; 32],
    ) -> Result<Option<StoredSession>, StoreError> {
        sqlx::query_as!(
            SessionRow,
            "SELECT session_id, user_id, created_at, expires_at, revoked_at
             FROM public.sessions
             WHERE token_sha256 = $1",
            &sha256[..],
        )
        .fetch_decoded_optional(self.pool)
        .await
    }

    /// Single-query authentication hot path: the live session
    /// (`liberty_sql.live_session`, migration 0123, inlined: the
    /// `sessions_token_sha256_key` and `users_pkey` probes) and `LEFT JOIN
    /// public.memberships` (`memberships_pkey`) in one round trip.
    ///
    /// Returns `None` when the token digest is unknown, the session is revoked
    /// or expired (`expires_at <= now`), the user is disabled (the one rule
    /// [`AccessCatalog::find_principal_by_token_digest`](super::AccessCatalog::find_principal_by_token_digest)
    /// reads too), or the session is bound to a project
    /// ([`Sessions::create_bound_to`]) other than `project` (any, when
    /// `project` is `None`). When a session is active,
    /// `role_name` is `Some` iff `project` was provided and the user holds a
    /// membership in that project.
    pub async fn find_active_by_digest(
        &self,
        sha256: &[u8; 32],
        project: Option<&ProjectId>,
        now: Timestamp,
    ) -> Result<Option<ActiveSession>, StoreError> {
        let now_dt = now.to_offset_date_time();
        let project_id = project.map(ProjectId::as_str);
        let Some(row) = sqlx::query!(
            r#"SELECT s.session_id AS "session_id!",
                      s.user_id AS "user_id!",
                      s.created_at AS "created_at!",
                      s.expires_at AS "expires_at!",
                      s.email AS "email!",
                      s.name AS "name!",
                      m.role_name AS "role_name?"
               FROM liberty_sql.live_session($1, $2) s
               LEFT JOIN public.memberships m
                 ON m.user_id = s.user_id
                AND m.project_id = $3
               WHERE s.bound_project_id IS NULL OR s.bound_project_id = $3"#,
            &sha256[..],
            now_dt,
            project_id,
        )
        .fetch_optional(self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(ActiveSession {
            session_id: row.session_id,
            user_id: decode("sessions.user_id", row.user_id)?,
            email: row.email,
            name: row.name,
            created_at: timestamp("sessions.created_at", row.created_at)?,
            expires_at: timestamp("sessions.expires_at", row.expires_at)?,
            role_name: row.role_name,
        }))
    }

    /// Marks session `id` as revoked; returns whether an active row was revoked.
    pub async fn revoke(&self, id: Uuid) -> Result<bool, StoreError> {
        sqlx::query_scalar!(
            "UPDATE public.sessions
             SET revoked_at = now()
             WHERE session_id = $1 AND revoked_at IS NULL
             RETURNING session_id",
            id,
        )
        .fetch_exists(self.pool)
        .await
    }

    /// Marks the session with `sha256` as revoked; returns whether an active
    /// row was revoked.
    pub async fn revoke_by_digest(&self, sha256: &[u8; 32]) -> Result<bool, StoreError> {
        sqlx::query_scalar!(
            "UPDATE public.sessions
             SET revoked_at = now()
             WHERE token_sha256 = $1 AND revoked_at IS NULL
             RETURNING session_id",
            &sha256[..],
        )
        .fetch_exists(self.pool)
        .await
    }

    /// Marks every unrevoked session belonging to `user` as revoked; returns
    /// the number of sessions revoked.
    pub async fn revoke_all_for_user(&self, user: &UserId) -> Result<u64, StoreError> {
        revoke_others(self.pool, user, None).await
    }

    /// Deletes up to `limit` sessions expired at or before `before` in oldest-
    /// first order (`sessions_expires_at` index); returns the count removed.
    pub async fn prune_expired(&self, before: Timestamp, limit: i64) -> Result<u64, StoreError> {
        if limit <= 0 {
            return Ok(0);
        }
        let cutoff = before.to_offset_date_time();
        let result = sqlx::query!(
            "DELETE FROM public.sessions
             WHERE session_id IN (
                 SELECT session_id
                 FROM public.sessions
                 WHERE expires_at <= $1
                 ORDER BY expires_at
                 LIMIT $2
             )",
            cutoff,
            limit,
        )
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_token_digest() {
        let user: UserId = "user-1".parse().unwrap();
        let digest = [0x42_u8; 32];
        let new_session = NewSession {
            user: &user,
            token_sha256: &digest,
            expires_at: Timestamp::from_micros(0).unwrap(),
        };
        let shown = format!("{new_session:?}");
        assert!(shown.contains("<redacted>"));
        assert!(!shown.contains("66"));
    }
}
