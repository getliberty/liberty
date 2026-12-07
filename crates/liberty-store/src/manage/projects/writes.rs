//! Project metadata updates and deletion (`project.update`, `project.delete`).
//!
//! **Lock order:** the management pipeline takes `FOR SHARE` on the owning
//! organization and `FOR NO KEY UPDATE` on the project (`tenant_lock.rs`)
//! before resolving scope. Deletion upgrades the project row lock to
//! `FOR UPDATE` (`lock_project_for_delete`), refuses while live or tombstoned
//! datasets or asset claims remain, and deletes the row inside a savepoint so
//! a racing write outside the pipeline still leaves the transaction usable.
//! Human review: tenancy, locks, data deletion.

use liberty_core::{ContentMcpPolicy, ProjectId};
use sqlx::{Connection, PgConnection};

use crate::catalog::{ProjectRow, StoredProject};
use crate::error::StoreError;
use crate::manage::savepoint::settle_delete;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// Why a project cannot be deleted right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectDeleteBlocker {
    /// One or more live datasets still exist in the project.
    HasLiveDatasets,
    /// Deleted datasets or asset claims are still awaiting background purge.
    DatasetsPurging,
}

impl ManageCatalog {
    /// Renames `project` in `scope`; [`StoreError::ProjectNotFound`] when
    /// missing or outside the scope.
    pub async fn update_project(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        display_name: &str,
    ) -> Result<ProjectRow, StoreError> {
        Self::update_project_columns(conn, scope, project, Some(display_name), None).await
    }

    /// Sets `project`'s Content MCP policy ceiling (`read`, `drafts`, or
    /// `publish`) in `scope`; [`StoreError::ProjectNotFound`] when missing or
    /// outside the scope.
    pub async fn set_project_content_mcp_policy(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        policy: ContentMcpPolicy,
    ) -> Result<ProjectRow, StoreError> {
        Self::update_project_columns(conn, scope, project, None, Some(policy)).await
    }

    /// Single scoped `UPDATE public.projects` shared by project metadata and
    /// policy updates.
    async fn update_project_columns(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        display_name: Option<&str>,
        policy: Option<ContentMcpPolicy>,
    ) -> Result<ProjectRow, StoreError> {
        sqlx::query_as!(
            StoredProject,
            "UPDATE public.projects p
             SET display_name = COALESCE($3, p.display_name),
                 content_mcp_policy = COALESCE($4, p.content_mcp_policy)
             WHERE p.project_id = ANY($1) AND p.project_id = $2
             RETURNING p.project_id, p.organization_id, p.display_name, p.features,
                       p.content_mcp_policy, p.created_at",
            &scope.project_ids() as &[&str],
            project.as_ref(),
            display_name,
            policy.map(ContentMcpPolicy::as_str),
        )
        .fetch_optional(conn)
        .await?
        .ok_or(StoreError::ProjectNotFound)?
        .try_into()
    }

    /// Locks `project` (`FOR UPDATE`) in `scope` and returns its creation
    /// instant in Unix microseconds: the identity a deletion is confirmed
    /// against. `None` when missing or gone; [`StoreError::ProjectNotFound`]
    /// when outside the scope.
    pub async fn lock_project_for_delete(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Option<i64>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM p.created_at) * 1000000)::bigint AS "micros!"
               FROM public.projects p
               WHERE p.project_id = ANY($1) AND p.project_id = $2
               FOR UPDATE OF p"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Checks whether `project` still has datasets (live or tombstoned) or
    /// asset claims that block deletion. Call after
    /// [`Self::lock_project_for_delete`].
    pub async fn project_delete_blocker(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Option<ProjectDeleteBlocker>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query!(
            r#"SELECT
                 EXISTS(
                   SELECT 1 FROM public.live_datasets d
                   WHERE d.project_id = p.project_id
                 ) AS "has_live!",
                 EXISTS(
                   SELECT 1 FROM public.datasets d WHERE d.deleted_at IS NOT NULL
                   AND d.project_id = p.project_id
                 ) AS "has_tombstones!",
                 EXISTS(
                   SELECT 1 FROM public.asset_claims c
                   WHERE c.project_id = p.project_id
                 ) AS "has_claims!"
               FROM public.projects p
               WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
        )
        .fetch_optional(conn)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.has_live {
            Ok(Some(ProjectDeleteBlocker::HasLiveDatasets))
        } else if row.has_tombstones || row.has_claims {
            Ok(Some(ProjectDeleteBlocker::DatasetsPurging))
        } else {
            Ok(None)
        }
    }

    /// Deletes `project` in `scope`; `false` when already absent. Roles,
    /// memberships, CORS origins, GraphQL APIs, invitations, access requests,
    /// project-bound sessions, user preferences and webhooks cascade;
    /// `projects_cleanup_robots` removes project-managed robots and
    /// memberships. A foreign-key refusal rolls back only its savepoint and
    /// returns [`StoreError::ProjectNotEmpty`].
    pub async fn delete_project(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<bool, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let mut savepoint = conn.begin().await?;
        let deleted = sqlx::query_scalar!(
            "DELETE FROM public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
             RETURNING p.project_id",
            &scope.project_ids() as &[&str],
            project.as_ref(),
        )
        .fetch_optional(&mut *savepoint)
        .await;
        settle_delete(savepoint, deleted, StoreError::ProjectNotEmpty).await
    }
}
