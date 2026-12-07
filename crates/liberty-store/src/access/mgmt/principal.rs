//! Single-round-trip principal lookup and membership resolution
//! (`0024_access.sql`; task MF2). Human review: auth.

use liberty_core::{OrganizationId, ProjectId, RobotId, Timestamp, UserId};
use sqlx::{PgConnection, PgExecutor};

use crate::access::AccessCatalog;
use crate::catalog::decode;
use crate::error::StoreError;

/// A credential-backed principal resolved from a 32-byte token SHA-256 digest
/// (either an active session of an enabled user, or an unexpired robot): the
/// shared [`liberty_core::PrincipalId`].
pub use liberty_core::PrincipalId as ResolvedPrincipal;

/// The principal a bearer token presents, and the one project it
/// authenticates on when it is a session bound to one
/// ([`Sessions::create_bound_to`](crate::Sessions::create_bound_to); decision
/// `2026-12-18-session-admission-fix`). `None`: user-wide (robots, and every
/// other session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedPrincipal {
    /// Who the token proves.
    pub principal: ResolvedPrincipal,
    /// The project a bound session authenticates on.
    pub bound_project: Option<ProjectId>,
}

/// One organization membership resolved for a principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedOrganizationMembership {
    /// The organization id.
    pub organization: OrganizationId,
    /// The role names held in this organization.
    pub role_names: Vec<String>,
}

/// One direct project membership resolved for a principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProjectMembership {
    /// The project id.
    pub project: ProjectId,
    /// The role names held in this project.
    pub role_names: Vec<String>,
}

/// Every membership and instance-admin flag of one principal, loaded in a
/// single PostgreSQL round trip. Organization memberships carry their roles so
/// scope resolution (`ManageCatalog::resolve_scope`) expands organization
/// administrators to every project in their organization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedPrincipalMemberships {
    /// Whether the principal appears in `public.instance_admins`.
    pub is_instance_admin: bool,
    /// Direct organization memberships.
    pub organizations: Vec<ResolvedOrganizationMembership>,
    /// Direct project memberships.
    pub projects: Vec<ResolvedProjectMembership>,
}

struct MembershipUnionRow {
    kind: String,
    resource_id: String,
    role_names: Vec<String>,
}

impl AccessCatalog<'_> {
    /// Resolves a 32-byte bearer token SHA-256 digest at `now` into a user
    /// (a live session: unrevoked, unexpired, of an enabled user, read
    /// through `liberty_sql.live_session` as
    /// [`Sessions::find_active_by_digest`](crate::Sessions::find_active_by_digest)
    /// reads it, with the project it is bound to, if any) or a live robot
    /// (read through `liberty_sql.live_robot` as
    /// [`Tokens::find_for_project`](crate::Tokens::find_for_project) and
    /// [`Robots::find_active_by_digest`](crate::Robots::find_active_by_digest)
    /// read it) in one round trip.
    pub async fn find_principal_by_token_digest(
        &self,
        sha256: &[u8; 32],
        now: Timestamp,
    ) -> Result<Option<PresentedPrincipal>, StoreError> {
        let now_dt = now.to_offset_date_time();
        let Some(row) = sqlx::query!(
            r#"SELECT kind AS "kind!", principal_id AS "principal_id!",
                      bound_project_id AS "bound_project_id?"
               FROM (
                 SELECT 'user' AS kind, s.user_id AS principal_id, s.bound_project_id
                 FROM liberty_sql.live_session($1, $2) s
                 UNION ALL
                 SELECT 'robot' AS kind, r.robot_id AS principal_id, NULL::text
                 FROM liberty_sql.live_robot($1, $2) r
               ) matched
               LIMIT 1"#,
            &sha256[..],
            now_dt,
        )
        .fetch_optional(self.pool)
        .await?
        else {
            return Ok(None);
        };
        let principal = match row.kind.as_str() {
            "user" => ResolvedPrincipal::User(decode("sessions.user_id", row.principal_id)?),
            "robot" => ResolvedPrincipal::Robot(decode("robots.robot_id", row.principal_id)?),
            other => {
                return Err(StoreError::InvalidStoredValue {
                    column: "principal.kind",
                    value: other.to_owned(),
                    reason: "expected 'user' or 'robot'".to_owned(),
                });
            }
        };
        let bound_project = row
            .bound_project_id
            .map(|id| decode("sessions.bound_project_id", id))
            .transpose()?;
        Ok(Some(PresentedPrincipal {
            principal,
            bound_project,
        }))
    }

    /// Loads an active (non-disabled) user's instance-admin flag, organization
    /// memberships, and project memberships in one PostgreSQL round trip. A
    /// disabled or missing user resolves to empty memberships and
    /// `is_instance_admin = false`.
    pub async fn resolve_user_memberships(
        &self,
        user: &UserId,
    ) -> Result<ResolvedPrincipalMemberships, StoreError> {
        user_memberships(self.pool, user).await
    }

    /// Loads a robot's instance-admin flag, organization memberships, and
    /// project memberships in one PostgreSQL round trip.
    pub async fn resolve_robot_memberships(
        &self,
        robot: &RobotId,
    ) -> Result<ResolvedPrincipalMemberships, StoreError> {
        robot_memberships(self.pool, robot).await
    }

    /// [`resolve_user_memberships`](Self::resolve_user_memberships) on
    /// `conn`'s transaction: after a lock it took, it sees every change
    /// committed while it waited.
    pub async fn resolve_user_memberships_in(
        conn: &mut PgConnection,
        user: &UserId,
    ) -> Result<ResolvedPrincipalMemberships, StoreError> {
        user_memberships(conn, user).await
    }

    /// [`resolve_robot_memberships`](Self::resolve_robot_memberships) on
    /// `conn`'s transaction.
    pub async fn resolve_robot_memberships_in(
        conn: &mut PgConnection,
        robot: &RobotId,
    ) -> Result<ResolvedPrincipalMemberships, StoreError> {
        robot_memberships(conn, robot).await
    }
}

async fn user_memberships<'e>(
    executor: impl PgExecutor<'e>,
    user: &UserId,
) -> Result<ResolvedPrincipalMemberships, StoreError> {
    let rows = sqlx::query_as!(
        MembershipUnionRow,
        r#"WITH active_user AS (
             SELECT user_id
             FROM public.users
             WHERE user_id = $1 AND disabled_at IS NULL
           )
           SELECT 'instance_admin' AS "kind!",
                  '' AS "resource_id!",
                  ARRAY[]::text[] AS "role_names!"
           FROM public.instance_admins ia
           JOIN active_user u ON u.user_id = ia.principal_id
           WHERE ia.principal_kind = 'user'
           UNION ALL
           SELECT 'organization', om.organization_id, ARRAY[om.role_name]
           FROM public.organization_memberships om
           JOIN active_user u ON u.user_id = om.user_id
           UNION ALL
           SELECT 'project', m.project_id, ARRAY[m.role_name]
           FROM public.memberships m
           JOIN active_user u ON u.user_id = m.user_id"#,
        user.as_str(),
    )
    .fetch_all(executor)
    .await?;
    collect_memberships(rows)
}

async fn robot_memberships<'e>(
    executor: impl PgExecutor<'e>,
    robot: &RobotId,
) -> Result<ResolvedPrincipalMemberships, StoreError> {
    let rows = sqlx::query_as!(
        MembershipUnionRow,
        r#"SELECT 'instance_admin' AS "kind!",
                  '' AS "resource_id!",
                  ARRAY[]::text[] AS "role_names!"
           FROM public.instance_admins
           WHERE principal_kind = 'robot' AND principal_id = $1
           UNION ALL
           SELECT resource_type, resource_id, role_names
           FROM public.robot_memberships
           WHERE robot_id = $1"#,
        robot.as_str(),
    )
    .fetch_all(executor)
    .await?;
    collect_memberships(rows)
}

fn collect_memberships(
    rows: Vec<MembershipUnionRow>,
) -> Result<ResolvedPrincipalMemberships, StoreError> {
    let mut resolved = ResolvedPrincipalMemberships::default();
    for row in rows {
        match row.kind.as_str() {
            "instance_admin" => resolved.is_instance_admin = true,
            "organization" => resolved.organizations.push(ResolvedOrganizationMembership {
                organization: decode("organization_id", row.resource_id)?,
                role_names: row.role_names,
            }),
            "project" => resolved.projects.push(ResolvedProjectMembership {
                project: decode("project_id", row.resource_id)?,
                role_names: row.role_names,
            }),
            other => {
                return Err(StoreError::InvalidStoredValue {
                    column: "membership.kind",
                    value: other.to_owned(),
                    reason: "expected 'instance_admin', 'organization', or 'project'".to_owned(),
                });
            }
        }
    }
    resolved
        .organizations
        .sort_unstable_by(|a, b| a.organization.as_str().cmp(b.organization.as_str()));
    resolved
        .projects
        .sort_unstable_by(|a, b| a.project.as_str().cmp(b.project.as_str()));
    Ok(resolved)
}
