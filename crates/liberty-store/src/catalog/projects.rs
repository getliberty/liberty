//! Projects: one primary-key statement per call.

use liberty_core::{ContentMcpPolicy, ProjectId};
use time::OffsetDateTime;

use super::model::decode;
use super::{Catalog, NewProject, ProjectRow};
use crate::error::StoreError;
use crate::manage::ManageCatalog;

impl Catalog {
    /// Creates the project in its organization, or updates its name and
    /// features (idempotent; the dev bootstrap calls it at every start).
    /// Unscoped: the dev bootstrap and seed only; management creates
    /// projects through [`ManageCatalog::create_project`](crate::ManageCatalog::create_project).
    pub async fn upsert_project(&self, project: &NewProject) -> Result<(), StoreError> {
        sqlx::query!(
            "INSERT INTO projects (project_id, organization_id, display_name, features)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (project_id) DO UPDATE
             SET display_name = EXCLUDED.display_name, features = EXCLUDED.features",
            project.id.as_str(),
            project.organization.as_str(),
            project.display_name,
            &project.features,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The project; [`StoreError::ProjectNotFound`] when absent (the
    /// management catalog's statement, with a one-project scope).
    pub async fn project(&self, id: &ProjectId) -> Result<ProjectRow, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::project_in(&mut conn, &[id.as_ref()], id).await
    }

    /// The stored projects among `ids`, by id; ids with no project are
    /// left out. Its callers authorized every id already (the data plane's
    /// `GET /projects` lists the projects the caller's credentials reach;
    /// task Q8).
    pub async fn projects_in(&self, ids: &[ProjectId]) -> Result<Vec<ProjectRow>, StoreError> {
        let ids: Vec<&str> = ids.iter().map(ProjectId::as_str).collect();
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::projects_among(&mut conn, &ids).await
    }

    /// The project's live Content MCP ceiling (`projects.content_mcp_policy`),
    /// or `None` when the project does not exist. One primary-key read.
    pub async fn project_content_mcp_policy(
        &self,
        id: &ProjectId,
    ) -> Result<Option<ContentMcpPolicy>, StoreError> {
        let row = sqlx::query_scalar!(
            "SELECT content_mcp_policy FROM public.projects WHERE project_id = $1",
            id.as_str(),
        )
        .fetch_optional(self.pool.raw())
        .await?;
        row.map(|value| decode("projects.content_mcp_policy", value))
            .transpose()
    }
}

/// A `projects` row as read (also by the management catalog).
pub(crate) struct StoredProject {
    pub(crate) project_id: String,
    pub(crate) organization_id: String,
    pub(crate) display_name: String,
    pub(crate) features: Vec<String>,
    pub(crate) content_mcp_policy: String,
    pub(crate) created_at: OffsetDateTime,
}

impl TryFrom<StoredProject> for ProjectRow {
    type Error = StoreError;

    fn try_from(row: StoredProject) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("projects.project_id", row.project_id)?,
            organization: decode("projects.organization_id", row.organization_id)?,
            display_name: row.display_name,
            features: row.features,
            content_mcp_policy: decode("projects.content_mcp_policy", row.content_mcp_policy)?,
            created_at: row.created_at,
        })
    }
}
