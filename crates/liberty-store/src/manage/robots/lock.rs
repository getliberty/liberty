//! The row lock a robot's delete is checked and confirmed against, and the
//! delete. Both lock the projects the robot holds a role in first
//! (`liberty_sql.lock_managed_robot_access`, migration 0119), the order
//! of every membership writer, then the robot row. Human review: auth,
//! concurrency.

use liberty_core::{ProjectId, RobotId};
use sqlx::PgConnection;

use crate::error::StoreError;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// A project's robot, locked until the transaction ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedRobot {
    /// When it was created, in Unix microseconds.
    pub created_at: i64,
    /// Its role names on the project (empty when it holds none).
    pub role_names: Vec<String>,
}

impl ManageCatalog {
    /// Locks the projects robot `id` of `project` holds a role in, then the
    /// robot, until the transaction ends: when it was created (the identity
    /// a delete is confirmed against) and its roles there (what a delete's
    /// role ceiling compares). `None` when the project manages no such
    /// robot; [`StoreError::ProjectNotFound`] when the scope does not hold
    /// the project.
    pub async fn lock_robot(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &RobotId,
    ) -> Result<Option<LockedRobot>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query!(
            r#"WITH locked AS (SELECT liberty_sql.lock_managed_robot_access($1, $3))
               SELECT (EXTRACT(EPOCH FROM r.created_at) * 1000000)::bigint AS "micros!",
                      COALESCE((SELECT m.role_names FROM public.robot_memberships m
                                WHERE (m.robot_id, m.resource_type, m.resource_id)
                                    = (r.robot_id, 'project', r.managed_by_id)),
                               '{}') AS "role_names!"
               FROM locked, public.robots r
               WHERE r.robot_id = $3 AND r.managed_by_kind = 'project'
                 AND r.managed_by_id = $2 AND r.managed_by_id = ANY($1)
               FOR UPDATE OF r"#,
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|row| LockedRobot {
            created_at: row.micros,
            role_names: row.role_names,
        }))
    }

    /// Deletes robot `id` of `project` with its memberships (cascade),
    /// after locking the projects it holds a role in; whether one was
    /// deleted ([`StoreError::ProjectNotFound`] when the scope does not hold
    /// the project). Its token stops matching any row once the transaction
    /// commits.
    pub async fn delete_robot(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        id: &RobotId,
    ) -> Result<bool, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let deleted = sqlx::query!(
            "WITH locked AS (SELECT liberty_sql.lock_managed_robot_access($1, $3))
             DELETE FROM public.robots r USING locked, public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND r.managed_by_kind = 'project' AND r.managed_by_id = p.project_id
               AND r.robot_id = $3",
            &scope.project_ids() as &[&str],
            project.as_str(),
            id.as_str(),
        )
        .execute(conn)
        .await?;
        Ok(deleted.rows_affected() == 1)
    }
}
