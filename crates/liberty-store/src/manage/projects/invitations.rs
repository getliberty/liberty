//! Invitations of the scope's projects (task MU3): issue, page, revoke and
//! reissue, scoped like every management statement, and accept, whose
//! authority is the accept code instead of a scope (the invitee has none in
//! the project until it joins). Only the SHA-256 digest of a code is
//! stored; expiry and acceptance read the database clock, so one clock
//! decides. At most one pending invitation per project and e-mail address,
//! case-insensitively (`invitations_active_project_email`).
//! Human review: auth, tenancy, transactions.

use std::fmt;
use std::num::NonZeroU8;
use std::time::Duration;

use liberty_core::{InviteId, ProjectId, REDACTED, UserId};
use sqlx::{Connection, PgConnection};

use crate::access::{InvitationRow, StoredInvitation, decode_invitation};
use crate::error::StoreError;
use crate::manage::{AuditActorKind, ManageCatalog, Refusal, TenantScope, settle};
use crate::pool::{MapQueryExt as _, ScalarQueryExt as _};
use crate::sqlstate::constraint_name;

/// An invitation to issue.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InvitationDraft<'a> {
    /// A fresh invitation id.
    pub id: &'a InviteId,
    /// The project it invites to.
    pub project: &'a ProjectId,
    /// The invitee's e-mail address (`EmailAddress::check` holds).
    pub email: &'a str,
    /// The project role accepting it grants.
    pub role_name: &'a str,
    /// The inviter: its audit actor kind and id.
    pub invited_by: (AuditActorKind, &'a str),
    /// SHA-256 digest of the single-use accept code.
    pub code_sha256: &'a [u8; 32],
    /// How long the code accepts, from the database's `now()`.
    pub valid_for: Duration,
}

/// Never prints the accept-code digest.
impl fmt::Debug for InvitationDraft<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InvitationDraft")
            .field("id", &self.id)
            .field("project", &self.project)
            .field("role_name", &self.role_name)
            .field("code_sha256", &REDACTED)
            .field("valid_for", &self.valid_for)
            .finish_non_exhaustive()
    }
}

/// What issuing an invitation did. A project outside the scope is
/// [`StoreError::ProjectNotFound`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvitationIssue {
    /// Stored, pending.
    Issued(StoredInvitation),
    /// The project has no role with that name.
    RoleNotFound,
    /// The address already has a pending invitation to the project.
    PendingExists,
}

/// What accepting an invitation did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvitationAcceptance {
    /// The user joined the project with the invitation's role; the code is
    /// spent.
    Accepted(StoredInvitation),
    /// No pending, unexpired invitation has this code for this active user
    /// (or its role is gone): nothing changed.
    NoInvitation,
    /// The user is a member of the project already: nothing changed and
    /// the code stays pending.
    AlreadyMember,
}

/// A code's validity as `make_interval(secs => …)` takes it.
fn seconds(valid_for: Duration) -> f64 {
    valid_for.as_secs_f64()
}

impl ManageCatalog {
    /// Issues `draft` when the scope holds its project and the project has
    /// its role. A refusal rolls back only this statement (a savepoint).
    pub async fn issue_invitation(
        conn: &mut PgConnection,
        scope: &TenantScope,
        draft: InvitationDraft<'_>,
    ) -> Result<InvitationIssue, StoreError> {
        scope
            .project(draft.project)
            .ok_or(StoreError::ProjectNotFound)?;
        let mut savepoint = conn.begin().await?;
        let issued = sqlx::query_as!(
            InvitationRow,
            "INSERT INTO public.invitations (invite_id, project_id, email, role_name,
               invited_by, invited_by_kind, code_sha256, expires_at)
             SELECT $3, p.project_id, $4, r.role_name, $5, $9, $6, now() + make_interval(secs => $7)
             FROM public.projects p
             JOIN public.roles r ON r.project_id = p.project_id AND r.role_name = $8
             WHERE p.project_id = ANY($1) AND p.project_id = $2
             RETURNING invite_id, project_id, email, role_name, invited_by,
                       created_at, expires_at, accepted_at, revoked_at",
            &scope.project_ids() as &[&str],
            draft.project.as_str(),
            draft.id.as_str(),
            draft.email,
            draft.invited_by.1,
            &draft.code_sha256[..],
            seconds(draft.valid_for),
            draft.role_name,
            draft.invited_by.0.as_str(),
        )
        .fetch_optional(&mut *savepoint)
        .await;
        match settle(savepoint, issued).await? {
            Ok(Some(row)) => Ok(InvitationIssue::Issued(decode_invitation(row)?)),
            Ok(None) | Err(Refusal::ParentGone) => Ok(InvitationIssue::RoleNotFound),
            Err(Refusal::Taken(error))
                if constraint_name(&error) == Some("invitations_active_project_email") =>
            {
                Ok(InvitationIssue::PendingExists)
            }
            // A random 128-bit id or 256-bit code met an existing one.
            Err(Refusal::Taken(error)) => Err(error.into()),
        }
    }

    /// The invitations of `project` in id order, after `after`, at most
    /// `limit`: O(n + k log k) over the project's n invitations
    /// (`invitations_project`), k = `limit`.
    pub async fn invitation_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        after: Option<&InviteId>,
        limit: NonZeroU8,
    ) -> Result<Vec<StoredInvitation>, StoreError> {
        let page = scope.project_page(project, after.map(InviteId::as_str), limit)?;
        sqlx::query_as!(
            InvitationRow,
            "SELECT i.invite_id, i.project_id, i.email, i.role_name, i.invited_by,
                    i.created_at, i.expires_at, i.accepted_at, i.revoked_at
             FROM public.projects p
             JOIN public.invitations i ON i.project_id = p.project_id
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND i.invite_id > COALESCE($3::text, '')
             ORDER BY i.invite_id LIMIT $4",
            &page.projects as &[&str],
            page.project,
            page.after,
            page.limit,
        )
        .fetch_decoded_all(conn)
        .await
    }

    /// Revokes pending invitation `id` of `project`; its code stops
    /// accepting. `false` when the project has no such pending invitation;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold it.
    pub async fn revoke_invitation(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &InviteId,
    ) -> Result<bool, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        sqlx::query_scalar!(
            "UPDATE public.invitations i SET revoked_at = now()
             FROM public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND i.project_id = p.project_id AND i.invite_id = $3
               AND i.accepted_at IS NULL AND i.revoked_at IS NULL
             RETURNING i.invite_id",
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
        )
        .fetch_exists(conn)
        .await
    }

    /// Replaces the code of pending invitation `id` of `project` with
    /// `code_sha256`, valid for `valid_for` from now, and transfers inviter
    /// attribution (`invited_by`, `invited_by_kind`) to `invited_by`: the old
    /// code stops accepting. `None` when the project has no such pending
    /// invitation; [`StoreError::ProjectNotFound`] when the scope does not
    /// hold it.
    pub async fn reissue_invitation(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (project, id): (&ProjectId, &InviteId),
        invited_by: (AuditActorKind, &str),
        code_sha256: &[u8; 32],
        valid_for: Duration,
    ) -> Result<Option<StoredInvitation>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        sqlx::query_as!(
            InvitationRow,
            "UPDATE public.invitations i
             SET code_sha256 = $4,
                 expires_at = now() + make_interval(secs => $5),
                 invited_by = $6,
                 invited_by_kind = $7
             FROM public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND i.project_id = p.project_id AND i.invite_id = $3
               AND i.accepted_at IS NULL AND i.revoked_at IS NULL
             RETURNING i.invite_id, i.project_id, i.email, i.role_name, i.invited_by,
                       i.created_at, i.expires_at, i.accepted_at, i.revoked_at",
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
            &code_sha256[..],
            seconds(valid_for),
            invited_by.1,
            invited_by.0.as_str(),
        )
        .fetch_decoded_optional(conn)
        .await
    }

    /// Spends the pending, unexpired invitation whose code has
    /// `code_sha256`: active `user` joins its project with exactly its role,
    /// in one statement. With `email_must_match`, only a user whose e-mail
    /// address equals the invited one (case-insensitively) may accept.
    /// Unscoped: the code is the authority. A refusal rolls back only this
    /// statement (a savepoint). The project is locked before the invitation
    /// row and before the membership is written (`projects -> invitations`),
    /// matching every other writer (migration 0116).
    pub async fn accept_invitation(
        conn: &mut PgConnection,
        user: &UserId,
        code_sha256: &[u8; 32],
        email_must_match: bool,
    ) -> Result<InvitationAcceptance, StoreError> {
        let mut savepoint = conn.begin().await?;
        let accepted = sqlx::query_as!(
            InvitationRow,
            r#"WITH locked AS MATERIALIZED (
                 SELECT i.project_id,
                        liberty_sql.lock_access_projects(ARRAY[i.project_id], '{}') AS _locked
                 FROM public.invitations i
                 WHERE i.code_sha256 = $1
                   AND i.accepted_at IS NULL AND i.revoked_at IS NULL AND i.expires_at > now()),
               invite AS MATERIALIZED (
                 SELECT i.invite_id, i.project_id, i.role_name
                 FROM locked
                 JOIN public.invitations i ON i.project_id = locked.project_id
                 JOIN public.users u ON u.user_id = $2 AND u.disabled_at IS NULL
                 WHERE i.code_sha256 = $1
                   AND i.accepted_at IS NULL AND i.revoked_at IS NULL AND i.expires_at > now()
                   AND (NOT $3 OR lower(u.email) COLLATE "C" = lower(i.email) COLLATE "C")
                 FOR UPDATE OF i),
               joined AS (
                 INSERT INTO public.memberships (project_id, user_id, role_name)
                 SELECT invite.project_id, $2, invite.role_name FROM invite
                 RETURNING project_id)
               UPDATE public.invitations i SET accepted_at = now()
               FROM invite, joined
               WHERE i.invite_id = invite.invite_id
               RETURNING i.invite_id, i.project_id, i.email, i.role_name, i.invited_by,
                         i.created_at, i.expires_at, i.accepted_at, i.revoked_at"#,
            &code_sha256[..],
            user.as_str(),
            email_must_match,
        )
        .fetch_optional(&mut *savepoint)
        .await;
        Ok(match settle(savepoint, accepted).await? {
            Ok(Some(row)) => InvitationAcceptance::Accepted(decode_invitation(row)?),
            // The role or project went away since the invitation was issued.
            Ok(None) | Err(Refusal::ParentGone) => InvitationAcceptance::NoInvitation,
            Err(Refusal::Taken(_)) => InvitationAcceptance::AlreadyMember,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_code_digest() {
        let id: InviteId = "inv-1".parse().unwrap();
        let project: ProjectId = "p1".parse().unwrap();
        let digest = [0x7c_u8; 32];
        let draft = InvitationDraft {
            id: &id,
            project: &project,
            email: "alice@example.test",
            role_name: "editor",
            invited_by: (AuditActorKind::User, "admin"),
            code_sha256: &digest,
            valid_for: Duration::from_secs(3600),
        };
        let shown = format!("{draft:?}");
        assert!(shown.contains("<redacted>"));
        assert!(!shown.contains("124"));
    }
}
