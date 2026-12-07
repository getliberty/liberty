//! Workspace schema reads. Resolve the current dataset and its deployments
//! in one snapshot, including the project owner for management callers.

use liberty_core::{DatasetScope, DocumentId, OrganizationId, ProjectId};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::catalog::{WorkspaceManifest, decode};
use crate::error::StoreError;
use crate::manage::{ManageCatalog, TenantScope, joined};

/// Discovery fields independent of the manifest and display title size.
#[derive(Debug)]
pub struct ManifestHeader {
    /// Normalized workspace and optional tag.
    pub id: DocumentId,
    /// Original workspace name.
    pub name: String,
    /// Deployment tag, when present.
    pub tag: Option<String>,
    /// Manifest format version.
    pub version: String,
}

struct Row {
    header: ManifestHeader,
    title: Option<String>,
    schema: Option<String>,
    created_at: OffsetDateTime,
}

impl Row {
    fn body(self) -> Result<(ManifestHeader, String), StoreError> {
        Ok((
            self.header,
            joined("workspace_schemas.manifest", self.schema)?,
        ))
    }

    fn full(mut self) -> Result<(WorkspaceManifest, OffsetDateTime), StoreError> {
        let title = self.title.take();
        let created_at = self.created_at;
        let (header, schema) = self.body()?;
        Ok((
            WorkspaceManifest {
                id: header.id,
                name: header.name,
                tag: header.tag,
                version: header.version,
                title,
                schema,
            },
            created_at,
        ))
    }
}

enum Selection<'a> {
    Headers,
    Body(&'a DocumentId),
    Full(Option<&'a DocumentId>),
}

impl ManageCatalog {
    /// Bounded discovery in schema id order. No manifest bodies are loaded.
    pub async fn schema_summaries(
        conn: &mut PgConnection,
        tenant: &TenantScope,
        scope: &DatasetScope,
    ) -> Result<Vec<ManifestHeader>, StoreError> {
        let rows = read(conn, scope, Some(tenant), Selection::Headers).await?;
        Ok(rows.into_iter().map(|row| row.header).collect())
    }

    /// The named deployment, if it exists in the current dataset.
    pub async fn workspace_manifest(
        conn: &mut PgConnection,
        tenant: &TenantScope,
        scope: &DatasetScope,
        id: &DocumentId,
    ) -> Result<Option<(ManifestHeader, String)>, StoreError> {
        let mut rows = read(conn, scope, Some(tenant), Selection::Body(id)).await?;
        rows.pop().map(Row::body).transpose()
    }

    /// Full records for the CLI's already authorized data-plane route.
    pub(crate) async fn workspace_manifests_in(
        conn: &mut PgConnection,
        scope: &DatasetScope,
        id: Option<&DocumentId>,
    ) -> Result<Vec<(WorkspaceManifest, OffsetDateTime)>, StoreError> {
        read(conn, scope, None, Selection::Full(id))
            .await?
            .into_iter()
            .map(Row::full)
            .collect()
    }
}

/// Management reads bind the scoped project and its organization together.
/// The HTTP route supplies an already authorized dataset scope.
fn project_scope<'a>(
    scope: &'a DatasetScope,
    tenant: Option<&'a TenantScope>,
) -> Result<(&'a ProjectId, Option<&'a OrganizationId>), StoreError> {
    let Some(tenant) = tenant else {
        return Ok((&scope.project, None));
    };
    let project = tenant
        .project(&scope.project)
        .ok_or(StoreError::ProjectNotFound)?;
    Ok((&project.id, Some(&project.organization)))
}

async fn read(
    conn: &mut PgConnection,
    scope: &DatasetScope,
    tenant: Option<&TenantScope>,
    selection: Selection<'_>,
) -> Result<Vec<Row>, StoreError> {
    let (project, owner) = project_scope(scope, tenant)?;
    let (id, body, title) = match selection {
        Selection::Headers => (None, false, false),
        Selection::Body(id) => (Some(id), true, false),
        Selection::Full(id) => (id, true, true),
    };
    let rows = sqlx::query!(
            r#"SELECT d.dataset_id AS "dataset_id?", s.schema_id AS "schema_id?",
                      s.workspace_name AS "workspace_name?", CASE WHEN $6 THEN s.title END AS "title?",
                      s.tag, s.version AS "version?", CASE WHEN $5 THEN s.manifest::text END AS "manifest?",
                      s.created_at AS "created_at?"
               FROM public.projects p
               LEFT JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $2
               LEFT JOIN public.workspace_schemas s
                 ON s.dataset_id = d.dataset_id AND ($3::text IS NULL OR s.schema_id = $3)
               WHERE p.project_id = ANY($1) AND ($4::text IS NULL OR p.organization_id = $4)
               ORDER BY s.schema_id"#,
            &[project.as_str()] as &[&str],
            scope.dataset.as_str(),
            id.map(ToString::to_string),
            owner.map(OrganizationId::as_str),
            body,
            title,
        )
        .fetch_all(conn)
        .await?;
    let first = rows.first().ok_or(StoreError::ProjectNotFound)?;
    if first.dataset_id.is_none() {
        return Err(StoreError::DatasetNotFound(scope.clone()));
    }
    if first.schema_id.is_none() {
        return Ok(Vec::new());
    }
    rows.into_iter()
        .map(|row| {
            let key = "workspace_schemas.schema_id";
            Ok(Row {
                header: ManifestHeader {
                    id: decode(key, joined(key, row.schema_id)?)?,
                    name: joined("workspace_schemas.workspace_name", row.workspace_name)?,
                    tag: row.tag,
                    version: joined("workspace_schemas.version", row.version)?,
                },
                title: row.title,
                schema: row.manifest,
                created_at: joined("workspace_schemas.created_at", row.created_at)?,
            })
        })
        .collect()
}
