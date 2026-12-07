//! Direct human memberships of a project in the scope: read a page, and
//! change one (task MU3: add, set its role, remove). A change locks the
//! project row first ([`ManageCatalog::lock_member`]), so changes to one
//! project's members run one at a time, always in the same lock order
//! (project, then member, then the role's holders): a check such as "one
//! administrator stays" sees every change committed before it.
//! Robots are never members here (`robot_memberships`).
//! Human review required for tenant scope, membership visibility and the
//! lock order.

use std::num::NonZeroU8;

use liberty_core::{ProjectId, UserId};
use sqlx::{Connection, PgConnection};

use crate::catalog::decode;
use crate::error::StoreError;
use crate::manage::{ManageCatalog, Refusal, TenantScope, joined, settle};
use crate::pool::ScalarQueryExt as _;

/// One scoped human assignment and its public profile. The management
/// command decides which profile fields the caller can see.
#[derive(Clone, PartialEq, Eq)]
pub struct MemberRow {
    /// Local account.
    pub user_id: UserId,
    /// Direct assignment, including custom project roles.
    pub role_name: String,
    /// Account display name.
    pub name: String,
    /// Account email address.
    pub email: String,
}

/// A direct member's row (of a project or an organization), locked until
/// the transaction ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedMember {
    /// The stored role, which may be custom.
    pub role_name: String,
    /// When the membership was created, in Unix microseconds: the identity
    /// a removal is confirmed against (a removal and re-add is another row).
    pub created_at: i64,
}

/// What adding a member or setting a member's role did (in a project or an
/// organization). A project outside the scope is
/// [`StoreError::ProjectNotFound`], an organization
/// [`StoreError::OrganizationNotFound`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberWrite {
    /// Stored.
    Written,
    /// Nothing to write: setting a role, the user is not a direct member;
    /// adding a member, no account has the user id.
    Missing,
    /// The project has no role with that name (never for an organization:
    /// its roles are built in).
    RoleNotFound,
}

impl ManageCatalog {
    /// Direct human memberships, including custom role names. Only the
    /// returned page joins account profiles by primary key.
    /// The lateral page allows an index seek on `(project_id, user_id)`.
    /// The final sort handles at most k = limit rows, O(k log k).
    /// Empty text sorts before all valid IDs under the column's C collation
    /// (`users_user_id_check`). This keeps a generic plan indexable.
    pub async fn member_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        after: Option<&UserId>,
        limit: NonZeroU8,
    ) -> Result<Vec<MemberRow>, StoreError> {
        let scoped = scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let rows = sqlx::query!(
            r#"SELECT m.user_id AS "user_id?", m.role_name AS "role_name?",
                      u.name AS "name?", u.email AS "email?"
               FROM public.projects p
               LEFT JOIN LATERAL (
                 SELECT user_id, role_name FROM public.memberships
                 WHERE project_id = p.project_id AND user_id > COALESCE($3::text, '')
                 ORDER BY user_id LIMIT $4
               ) m ON TRUE
               LEFT JOIN public.users u ON u.user_id = m.user_id
               WHERE p.project_id = ANY($1) AND p.organization_id = $2
               ORDER BY m.user_id"#,
            &[scoped.id.as_str()] as &[&str],
            scoped.organization.as_str(),
            after.map(UserId::as_str),
            i64::from(limit.get()),
        )
        .fetch_all(conn)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        rows.into_iter()
            .filter_map(|row| {
                row.user_id
                    .map(|id| (id, row.role_name, row.name, row.email))
            })
            .map(|(id, role, name, email)| {
                Ok(MemberRow {
                    user_id: decode("memberships.user_id", id)?,
                    role_name: joined("memberships.role_name", role)?,
                    name: joined("users.name", name)?,
                    email: joined("users.email", email)?,
                })
            })
            .collect()
    }
    /// Locks `project` against other member changes, then `user`'s
    /// membership of it, until the transaction ends. `None` when the user is
    /// not a direct member; [`StoreError::ProjectNotFound`] when the scope
    /// does not hold the project. Every member change calls this first.
    pub async fn lock_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        user: &UserId,
    ) -> Result<Option<LockedMember>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let projects = scope.project_ids();
        sqlx::query_scalar!(
            "SELECT p.project_id FROM public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
             FOR NO KEY UPDATE OF p",
            &projects as &[&str],
            project.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        // The project went away since the scope was resolved.
        .ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query!(
            r#"SELECT m.role_name,
                      (EXTRACT(EPOCH FROM m.created_at) * 1000000)::bigint AS "micros!"
               FROM public.projects p
               JOIN public.memberships m ON m.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2 AND m.user_id = $3
               FOR UPDATE OF m"#,
            &projects as &[&str],
            project.as_str(),
            user.as_str(),
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|row| LockedMember {
            role_name: row.role_name,
            created_at: row.micros,
        }))
    }

    /// How many direct members of `project` with an enabled account hold
    /// `role_name`, each locked until the transaction ends
    /// (`memberships_role`): a disabled account cannot sign in to use the
    /// role. Call after [`lock_member`](Self::lock_member).
    pub async fn lock_role_holders(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        role_name: &str,
    ) -> Result<u64, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let holders = sqlx::query_scalar!(
            r#"WITH holders AS MATERIALIZED (
                 SELECT m.user_id FROM public.projects p
                 JOIN public.memberships m ON m.project_id = p.project_id
                 JOIN public.users u ON u.user_id = m.user_id AND u.disabled_at IS NULL
                 WHERE p.project_id = ANY($1) AND p.project_id = $2 AND m.role_name = $3
                 ORDER BY m.user_id
                 FOR UPDATE OF m)
               SELECT count(*) AS "count!" FROM holders"#,
            &scope.project_ids() as &[&str],
            project.as_str(),
            role_name,
        )
        .fetch_one(conn)
        .await?;
        u64::try_from(holders).map_err(|error| StoreError::InvalidStoredValue {
            column: "count(memberships)",
            value: holders.to_string(),
            reason: error.to_string(),
        })
    }

    /// Sets direct member `user`'s role in `project` to `role_name`
    /// ([`MemberWrite::Missing`]: not a member). A refusal rolls back only
    /// this statement (a savepoint).
    pub async fn set_member_role(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (project, user): (&ProjectId, &UserId),
        role_name: &str,
    ) -> Result<MemberWrite, StoreError> {
        savepoint_project_member_write(conn, scope, project, async |savepoint, projects| {
            sqlx::query_scalar!(
                "UPDATE public.memberships m SET role_name = $4
                 FROM public.projects p
                 WHERE p.project_id = ANY($1) AND p.project_id = $2
                   AND m.project_id = p.project_id AND m.user_id = $3
                 RETURNING m.user_id",
                projects as &[&str],
                project.as_str(),
                user.as_str(),
                role_name,
            )
            .fetch_optional(savepoint)
            .await
        })
        .await
    }

    /// Adds account `user` to `project` with `role_name`
    /// ([`MemberWrite::Missing`]: no such account). A refusal rolls back
    /// only this statement (a savepoint); a membership added since
    /// [`lock_member`](Self::lock_member) is the store's error.
    pub async fn add_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        (project, user): (&ProjectId, &UserId),
        role_name: &str,
    ) -> Result<MemberWrite, StoreError> {
        savepoint_project_member_write(conn, scope, project, async |savepoint, projects| {
            sqlx::query_scalar!(
                "INSERT INTO public.memberships (project_id, user_id, role_name)
                 SELECT p.project_id, u.user_id, $4
                 FROM public.projects p
                 JOIN public.users u ON u.user_id = $3
                 WHERE p.project_id = ANY($1) AND p.project_id = $2
                 RETURNING user_id",
                projects as &[&str],
                project.as_str(),
                user.as_str(),
                role_name,
            )
            .fetch_optional(savepoint)
            .await
        })
        .await
    }

    /// Removes direct member `user` from `project`; `false` when it is not
    /// one; [`StoreError::ProjectNotFound`] when the scope does not hold the
    /// project.
    pub async fn remove_member(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        user: &UserId,
    ) -> Result<bool, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        sqlx::query_scalar!(
            "DELETE FROM public.memberships m
             USING public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND m.project_id = p.project_id AND m.user_id = $3
             RETURNING m.user_id",
            &scope.project_ids() as &[&str],
            project.as_str(),
            user.as_str(),
        )
        .fetch_exists(conn)
        .await
    }
}

/// Checks `project` is in `scope`, then runs a project member write inside a
/// savepoint via [`savepoint_member_write`].
async fn savepoint_project_member_write(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    op: impl AsyncFnOnce(&mut PgConnection, &[&str]) -> Result<Option<String>, sqlx::Error>,
) -> Result<MemberWrite, StoreError> {
    scope.project(project).ok_or(StoreError::ProjectNotFound)?;
    let projects = scope.project_ids();
    savepoint_member_write(conn, async |savepoint| op(savepoint, &projects).await).await
}

/// Runs a member insert/update inside a savepoint and settles FK/unique
/// refusals into [`MemberWrite`].
pub(in crate::manage) async fn savepoint_member_write(
    conn: &mut PgConnection,
    op: impl AsyncFnOnce(&mut PgConnection) -> Result<Option<String>, sqlx::Error>,
) -> Result<MemberWrite, StoreError> {
    let mut savepoint = conn.begin().await?;
    let outcome = op(&mut savepoint).await;
    match settle(savepoint, outcome).await? {
        Ok(Some(_)) => Ok(MemberWrite::Written),
        Ok(None) => Ok(MemberWrite::Missing),
        Err(Refusal::ParentGone) => Ok(MemberWrite::RoleNotFound),
        Err(Refusal::Taken(error)) => Err(error.into()),
    }
}
