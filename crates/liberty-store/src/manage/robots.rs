//! Project robots (API tokens) of the scope's projects (task MA3): a page
//! of them, creating one with its project membership in one statement,
//! a robot replacing its own token digest, and (`lock`) the row lock a
//! delete is checked and confirmed against, and the delete. Only the 32-byte SHA-256 digest
//! of a token is ever written; no statement reads one back. A robot is
//! reached only through its managing project (`managed_by_kind =
//! 'project'`), and that project only through the scope. Locking, deleting
//! and rotating a robot lock the projects it holds a role in first
//! (`liberty_sql.lock_managed_robot_access`, migration 0119), the order
//! of every membership writer. Human review: auth, concurrency.

mod lock;

pub use lock::LockedRobot;

use std::fmt;
use std::num::NonZeroU8;

use liberty_core::{ProjectId, RobotId, Timestamp};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::scope::{ManageCatalog, TenantScope};
use crate::access::{debug_draft, timestamp};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::pool::MapQueryExt as _;

/// A robot managed by a project, with its roles on that project; never its
/// token or digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRobot {
    /// Its id.
    pub id: RobotId,
    /// The project that manages it.
    pub project: ProjectId,
    /// Its label, as given.
    pub label: String,
    /// Its role names on the project (empty when it holds none).
    pub role_names: Vec<String>,
    /// When it was created.
    pub created_at: Timestamp,
    /// When its token stops working (`None`: never).
    pub expires_at: Option<Timestamp>,
    /// When its token was last used (written at most once per
    /// `AuthLimits::last_used_flush`).
    pub last_used_at: Option<Timestamp>,
}

/// A robot to create in a project: its id, label, token digest, who
/// creates it, its expiry and its role names on the project.
#[derive(Clone, Copy)]
pub struct RobotDraft<'a> {
    /// The new robot's id.
    pub id: &'a RobotId,
    /// Its label.
    pub label: &'a str,
    /// The SHA-256 digest of its token.
    pub token_sha256: &'a [u8; 32],
    /// The actor creating it (`robots.created_by`).
    pub created_by: &'a str,
    /// When its token stops working (`None`: never).
    pub expires_at: Option<Timestamp>,
    /// Its role names on the project: non-empty, no duplicates.
    pub role_names: &'a [&'a str],
}

/// Never prints the token digest.
impl fmt::Debug for RobotDraft<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = (self.id, self.label, self.created_by, self.expires_at);
        debug_draft(f, "RobotDraft", shown)
            .field("role_names", &self.role_names)
            .finish()
    }
}

impl ManageCatalog {
    /// The robots `project` manages, in id order, after `after`, at most
    /// `limit`; [`StoreError::ProjectNotFound`] when the scope does not hold
    /// the project. O(log n + k) over the project's robots
    /// (`robots_pkey` seek, `robots_managed_by` filter), k = `limit`.
    pub async fn robot_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        after: Option<&RobotId>,
        limit: NonZeroU8,
    ) -> Result<Vec<ProjectRobot>, StoreError> {
        let page = scope.project_page(project, after.map(RobotId::as_str), limit)?;
        sqlx::query_as!(
            RobotRow,
            r#"SELECT r.robot_id, p.project_id, r.label, r.created_at, r.expires_at,
                      r.last_used_at, m.role_names AS "role_names?"
               FROM public.projects p
               JOIN public.robots r
                 ON r.managed_by_kind = 'project' AND r.managed_by_id = p.project_id
               LEFT JOIN public.robot_memberships m
                 ON m.robot_id = r.robot_id AND m.resource_type = 'project'
                AND m.resource_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND r.robot_id > COALESCE($3::text, '')
               ORDER BY r.robot_id LIMIT $4"#,
            &page.projects as &[&str],
            page.project,
            page.after,
            page.limit,
        )
        .fetch_decoded_all(conn)
        .await
    }

    /// Creates robot `draft` managed by `project`, holding `draft`'s roles
    /// there, in one statement; [`StoreError::ProjectNotFound`] when the
    /// scope does not hold the project (or it was deleted since).
    pub async fn create_robot(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        draft: RobotDraft<'_>,
    ) -> Result<ProjectRobot, StoreError> {
        let expires_at = draft.expires_at.map(Timestamp::to_offset_date_time);
        let row = sqlx::query_as!(
            RobotRow,
            r#"WITH target AS (
                 SELECT p.project_id FROM public.projects p
                 WHERE p.project_id = ANY($1) AND p.project_id = $2
                 FOR KEY SHARE
               ),
               robot AS (
                 INSERT INTO public.robots (
                   robot_id, label, token_sha256, created_by, expires_at,
                   managed_by_kind, managed_by_id
                 )
                 SELECT $3, $4, $5, $6, $7, 'project', target.project_id FROM target
                 RETURNING robot_id, managed_by_id, label, created_at, expires_at, last_used_at
               ),
               membership AS (
                 INSERT INTO public.robot_memberships (robot_id, resource_type, resource_id, role_names)
                 SELECT robot.robot_id, 'project', robot.managed_by_id, $8::text[] FROM robot
                 RETURNING role_names
               )
               SELECT robot.robot_id AS "robot_id!", robot.managed_by_id AS "project_id!",
                      robot.label AS "label!", robot.created_at AS "created_at!",
                      robot.expires_at, robot.last_used_at,
                      membership.role_names AS "role_names?"
               FROM robot, membership"#,
            &scope.project_ids() as &[&str],
            project.as_str(),
            draft.id.as_str(),
            draft.label,
            &draft.token_sha256[..],
            draft.created_by,
            expires_at,
            draft.role_names as &[&str],
        )
        .fetch_optional(conn)
        .await?;
        row.ok_or(StoreError::ProjectNotFound)?.try_into()
    }

    /// Replaces the token digest of robot `id`, managed by a project of the
    /// scope, with `token_sha256`, after locking the projects it holds a
    /// role in; the robot as it is now, or `None` when no project of the
    /// scope manages it. The old token stops matching any row when the
    /// transaction commits, and those projects' access generations move
    /// (migration 0119), so its open listeners end on every node.
    pub async fn rotate_robot(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &RobotId,
        token_sha256: &[u8; 32],
    ) -> Result<Option<ProjectRobot>, StoreError> {
        let row = sqlx::query_as!(
            RobotRow,
            r#"WITH locked AS (SELECT liberty_sql.lock_managed_robot_access($1, $2)),
               rotated AS (
                 UPDATE public.robots r SET token_sha256 = $3
                 FROM locked, public.projects p
                 WHERE p.project_id = ANY($1) AND r.robot_id = $2
                   AND r.managed_by_kind = 'project' AND r.managed_by_id = p.project_id
                 RETURNING r.robot_id, r.managed_by_id, r.label, r.created_at,
                           r.expires_at, r.last_used_at
               )
               SELECT rotated.robot_id AS "robot_id!", rotated.managed_by_id AS "project_id!",
                      rotated.label AS "label!", rotated.created_at AS "created_at!",
                      rotated.expires_at, rotated.last_used_at,
                      m.role_names AS "role_names?"
               FROM rotated
               LEFT JOIN public.robot_memberships m
                 ON m.robot_id = rotated.robot_id AND m.resource_type = 'project'
                AND m.resource_id = rotated.managed_by_id"#,
            &scope.project_ids() as &[&str],
            id.as_str(),
            &token_sha256[..],
        )
        .fetch_optional(conn)
        .await?;
        row.map(ProjectRobot::try_from).transpose()
    }
}

/// A robot row as read.
struct RobotRow {
    robot_id: String,
    project_id: String,
    label: String,
    created_at: OffsetDateTime,
    expires_at: Option<OffsetDateTime>,
    last_used_at: Option<OffsetDateTime>,
    role_names: Option<Vec<String>>,
}

impl TryFrom<RobotRow> for ProjectRobot {
    type Error = StoreError;

    fn try_from(row: RobotRow) -> Result<Self, StoreError> {
        let at = |column, value: Option<OffsetDateTime>| {
            value.map(|at| timestamp(column, at)).transpose()
        };
        Ok(Self {
            id: decode("robots.robot_id", row.robot_id)?,
            project: decode("robots.managed_by_id", row.project_id)?,
            label: row.label,
            // No membership row on its project: the robot holds no role
            // there (a legitimate state, not a failure).
            role_names: row.role_names.unwrap_or_default(),
            created_at: timestamp("robots.created_at", row.created_at)?,
            expires_at: at("robots.expires_at", row.expires_at)?,
            last_used_at: at("robots.last_used_at", row.last_used_at)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_debug_redacts_the_digest() {
        let id: RobotId = "r1".parse().unwrap();
        let digest = [0x5a_u8; 32];
        let draft = RobotDraft {
            id: &id,
            label: "ci",
            token_sha256: &digest,
            created_by: "alice",
            expires_at: None,
            role_names: &["viewer"],
        };
        let shown = format!("{draft:?}");
        assert!(shown.contains("<redacted>"), "{shown}");
        assert!(!shown.contains("90"), "{shown}");
    }
}
