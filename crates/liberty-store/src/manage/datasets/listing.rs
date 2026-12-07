//! Scoped live dataset listing shared with the data plane.

use liberty_core::{DatasetName, OrganizationId, ProjectId};
use sqlx::PgConnection;

use super::row::StoredDataset;
use crate::catalog::DatasetRow;
use crate::error::StoreError;
use crate::manage::joined;
use crate::manage::{ManageCatalog, TenantScope};

impl ManageCatalog {
    /// The live datasets of `project`, by name;
    /// [`StoreError::ProjectNotFound`] when the project is missing or
    /// outside the scope. One statement: the project row is outer-joined,
    /// so "no project" and "no datasets" differ.
    pub async fn datasets(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Vec<DatasetRow>, StoreError> {
        Self::datasets_in(conn, &scope.project_ids(), project).await
    }

    /// A page of live datasets. Match the scoped owner in the same statement
    /// so a project transfer cannot carry an old organization grant with it.
    pub async fn dataset_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
        after: Option<&DatasetName>,
        limit: std::num::NonZeroU8,
    ) -> Result<Vec<DatasetRow>, StoreError> {
        let scoped = scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        Self::list_datasets(
            conn,
            &[scoped.id.as_ref()],
            project,
            Some(&scoped.organization),
            after,
            Some(limit),
        )
        .await
    }

    /// [`datasets`](Self::datasets) among `projects`: also the data plane's
    /// [`Catalog::datasets`](crate::Catalog::datasets).
    pub(crate) async fn datasets_in(
        conn: &mut PgConnection,
        projects: &[&str],
        project: &ProjectId,
    ) -> Result<Vec<DatasetRow>, StoreError> {
        Self::list_datasets(conn, projects, project, None, None, None).await
    }

    async fn list_datasets(
        conn: &mut PgConnection,
        projects: &[&str],
        project: &ProjectId,
        owner: Option<&OrganizationId>,
        after: Option<&DatasetName>,
        limit: Option<std::num::NonZeroU8>,
    ) -> Result<Vec<DatasetRow>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT d.name AS "name?", d.acl_mode AS "acl_mode?", d.description,
                      d.created_by AS "created_by?", d.created_at AS "created_at?"
               FROM projects p
               LEFT JOIN live_datasets d ON d.project_id = p.project_id
                 AND ($4::text IS NULL OR d.name > $4)
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND ($3::text IS NULL OR p.organization_id = $3)
               ORDER BY d.name LIMIT $5"#,
            projects as &[&str],
            project.as_ref(),
            owner.map(OrganizationId::as_str),
            after.map(DatasetName::as_str),
            limit.map(|n| i64::from(n.get())),
        )
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        rows.into_iter()
            .filter(|row| row.name.is_some())
            .map(|row| {
                DatasetRow::try_from(StoredDataset {
                    name: joined("datasets.name", row.name)?,
                    acl_mode: joined("datasets.acl_mode", row.acl_mode)?,
                    description: row.description,
                    created_by: joined("datasets.created_by", row.created_by)?,
                    created_at: joined("datasets.created_at", row.created_at)?,
                })
            })
            .collect()
    }
}
