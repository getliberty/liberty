//! Locking a pending invitation and reading its inviter or role:
//! `lock_invitation_project` (acceptance's inviter check, decision
//! `2026-12-18-authorization-fixes`, locking the project before the
//! invitation) and `lock_invitation` (revocation's confirmation identity
//! and role-ceiling check).
//! Human review: auth, transactions.

use liberty_core::{InviteId, OrganizationId, ProjectId, RobotId, UserId};
use sqlx::PgConnection;

use crate::catalog::decode;
use crate::error::StoreError;
use crate::manage::{AuditActorKind, ManageCatalog, TenantScope};

/// A pending invitation, locked until the transaction ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedInvitation {
    /// When it was created, in Unix microseconds.
    pub created_at: i64,
    /// Its project role name (what revocation's role ceiling compares).
    pub role_name: String,
}

/// The pending invitation's place and inviter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationInviter {
    /// The organization of its project.
    pub organization: OrganizationId,
    /// Its project, locked until the transaction ends.
    pub project: ProjectId,
    /// Who issued it.
    pub by: Inviter,
}

/// Who issued an invitation (`invitations.invited_by_kind`, `invited_by`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inviter {
    /// A user.
    User(UserId),
    /// A robot.
    Robot(RobotId),
    /// The local operator.
    LocalOperator,
    /// Not known: an invitation from before migration `0120` that no audit
    /// row names.
    Unknown,
}

impl Inviter {
    fn decode(kind: Option<AuditActorKind>, id: String) -> Result<Self, StoreError> {
        Ok(match kind {
            Some(AuditActorKind::User) => Self::User(decode("invitations.invited_by", id)?),
            Some(AuditActorKind::Robot) => Self::Robot(decode("invitations.invited_by", id)?),
            Some(AuditActorKind::LocalOperator) => Self::LocalOperator,
            // The column's check admits no other kind.
            Some(AuditActorKind::System) | None => Self::Unknown,
        })
    }
}

impl ManageCatalog {
    /// Locks the project of the pending, unexpired invitation whose code
    /// hashes to `code_sha256` and answers its inviter; `None` when no
    /// such invitation is pending.
    pub async fn lock_invitation_project(
        conn: &mut PgConnection,
        code_sha256: &[u8; 32],
    ) -> Result<Option<InvitationInviter>, StoreError> {
        let row = sqlx::query!(
            r#"WITH invite AS (
                 SELECT p.organization_id, p.project_id, i.invited_by_kind, i.invited_by
                 FROM public.invitations i
                 JOIN public.projects p ON p.project_id = i.project_id
                 WHERE i.code_sha256 = $1
                   AND i.accepted_at IS NULL AND i.revoked_at IS NULL
                   AND i.expires_at > now()),
               locked AS (
                 SELECT liberty_sql.lock_access_projects(ARRAY[invite.project_id], '{}')
                 FROM invite)
               SELECT invite.organization_id AS "organization_id!",
                      invite.project_id AS "project_id!",
                      invite.invited_by_kind AS "kind: AuditActorKind",
                      invite.invited_by AS "invited_by!"
               FROM invite, locked"#,
            &code_sha256[..],
        )
        .fetch_optional(conn)
        .await?;
        row.map(|row| {
            Ok(InvitationInviter {
                organization: decode("projects.organization_id", row.organization_id)?,
                project: decode("projects.project_id", row.project_id)?,
                by: Inviter::decode(row.kind, row.invited_by)?,
            })
        })
        .transpose()
    }

    /// Locks pending invitation `id` of `project` until the transaction
    /// ends and returns when it was created (in Unix microseconds, the
    /// identity a revocation is confirmed against) and its role name (what
    /// revocation's role ceiling compares). `None` when the project has no
    /// such pending invitation; [`StoreError::ProjectNotFound`] when the
    /// scope does not hold the project.
    pub async fn lock_invitation(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &InviteId,
    ) -> Result<Option<LockedInvitation>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        Ok(sqlx::query_as!(
            LockedInvitation,
            r#"SELECT (EXTRACT(EPOCH FROM i.created_at) * 1000000)::bigint AS "created_at!",
                      i.role_name
               FROM public.projects p
               JOIN public.invitations i ON i.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2 AND i.invite_id = $3
                 AND i.accepted_at IS NULL AND i.revoked_at IS NULL
               FOR UPDATE OF i"#,
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }
}
