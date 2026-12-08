//! Deployed GraphQL APIs of the scope's projects: one per `(dataset, tag)`,
//! its deploy specification stored exactly as sent (task MG3 serves them).
//! Reads here; deploys and undeploys in `writes`.

mod writes;

use liberty_core::{DatasetName, DatasetScope, GraphqlTag, ProjectId};
use serde_json::value::RawValue;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::scope::{ManageCatalog, TenantScope, joined};
use crate::catalog::decode;
use crate::error::StoreError;

/// A deployed GraphQL API, without its specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphqlApiRow {
    /// The dataset it serves.
    pub dataset: DatasetName,
    /// Its tag.
    pub tag: GraphqlTag,
    /// The schema generation it was deployed with (`gen3`).
    pub generation: String,
    /// Whether the deploy asked for a playground.
    pub playground_enabled: bool,
    /// When it was first deployed.
    pub created_at: OffsetDateTime,
    /// When it was last deployed.
    pub updated_at: OffsetDateTime,
}

/// A deployed GraphQL API and its specification.
#[derive(Debug)]
pub struct DeployedGraphqlApi {
    /// The API.
    pub api: GraphqlApiRow,
    /// The specification, as `sanity graphql deploy` sent it.
    pub spec: Box<RawValue>,
}

impl ManageCatalog {
    /// The APIs of `project`'s live datasets, by dataset and tag;
    /// [`StoreError::ProjectNotFound`] when the project is missing or
    /// outside the scope.
    pub async fn graphql_apis(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<Vec<GraphqlApiRow>, StoreError> {
        Self::graphql_apis_in(conn, &scope.project_ids() as &[&str], project).await
    }

    /// [`graphql_apis`](Self::graphql_apis) among `projects`: also the data
    /// plane's [`Catalog::graphql_apis`](crate::Catalog::graphql_apis).
    pub(crate) async fn graphql_apis_in(
        conn: &mut PgConnection,
        projects: &[&str],
        project: &ProjectId,
    ) -> Result<Vec<GraphqlApiRow>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT g.dataset_name AS "dataset_name?", g.tag AS "tag?",
                      g.generation AS "generation?", g.playground_enabled AS "playground_enabled?",
                      g.created_at AS "created_at?", g.updated_at AS "updated_at?"
               FROM projects p
               LEFT JOIN (graphql_apis g
                          JOIN live_datasets d ON d.project_id = g.project_id
                                              AND d.name = g.dataset_name)
                 ON g.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
               ORDER BY g.dataset_name, g.tag"#,
            projects as &[&str],
            project.as_ref(),
        )
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        rows.into_iter()
            .filter(|row| row.tag.is_some())
            .map(|row| {
                GraphqlApiRow::try_from(StoredApi {
                    dataset_name: joined("graphql_apis.dataset_name", row.dataset_name)?,
                    tag: joined("graphql_apis.tag", row.tag)?,
                    generation: joined("graphql_apis.generation", row.generation)?,
                    playground_enabled: joined(
                        "graphql_apis.playground_enabled",
                        row.playground_enabled,
                    )?,
                    created_at: joined("graphql_apis.created_at", row.created_at)?,
                    updated_at: joined("graphql_apis.updated_at", row.updated_at)?,
                })
            })
            .collect()
    }

    /// The API at `dataset` and `tag`, with its specification; `None` when
    /// none is deployed there; [`StoreError::DatasetNotFound`] when the
    /// dataset is missing, deleted, or outside the scope. One statement:
    /// the API is outer-joined, so "no dataset" and "no API" differ.
    pub async fn graphql_api(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        tag: &GraphqlTag,
    ) -> Result<Option<DeployedGraphqlApi>, StoreError> {
        let row = sqlx::query!(
            r#"SELECT g.dataset_name AS "dataset_name?", g.tag AS "tag?",
                      g.generation AS "generation?", g.playground_enabled AS "playground_enabled?",
                      g.created_at AS "created_at?", g.updated_at AS "updated_at?",
                      g.spec::text AS "spec?"
               FROM live_datasets d
               LEFT JOIN graphql_apis g ON g.project_id = d.project_id
                                       AND g.dataset_name = d.name AND g.tag = $4
               WHERE d.project_id = ANY($1) AND d.project_id = $2 AND d.name = $3"#,
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            tag.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| StoreError::DatasetNotFound(dataset.clone()))?;
        let Some(spec) = row.spec else {
            return Ok(None);
        };
        let stored = StoredApi {
            dataset_name: joined("graphql_apis.dataset_name", row.dataset_name)?,
            tag: joined("graphql_apis.tag", row.tag)?,
            generation: joined("graphql_apis.generation", row.generation)?,
            playground_enabled: joined("graphql_apis.playground_enabled", row.playground_enabled)?,
            created_at: joined("graphql_apis.created_at", row.created_at)?,
            updated_at: joined("graphql_apis.updated_at", row.updated_at)?,
        };
        stored.with_spec(spec).map(Some)
    }

    /// The deployed API at `dataset` and `tag` among `projects`, with its
    /// specification: the data plane's
    /// [`Catalog::graphql_api`](crate::Catalog::graphql_api).
    /// [`StoreError::GraphqlApiNotFound`] when none is deployed there or its
    /// dataset is deleted.
    pub(crate) async fn graphql_api_in(
        conn: &mut PgConnection,
        projects: &[&str],
        dataset: &DatasetScope,
        tag: &GraphqlTag,
    ) -> Result<DeployedGraphqlApi, StoreError> {
        let row = sqlx::query!(
            r#"SELECT g.dataset_name, g.tag, g.generation, g.playground_enabled,
                      g.created_at, g.updated_at, g.spec::text AS "spec!"
               FROM graphql_apis g
               JOIN live_datasets d ON d.project_id = g.project_id AND d.name = g.dataset_name
               WHERE g.project_id = ANY($1) AND g.project_id = $2
                 AND g.dataset_name = $3 AND g.tag = $4"#,
            projects as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            tag.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::GraphqlApiNotFound)?;
        let stored = StoredApi {
            dataset_name: row.dataset_name,
            tag: row.tag,
            generation: row.generation,
            playground_enabled: row.playground_enabled,
            created_at: row.created_at,
            updated_at: row.updated_at,
        };
        stored.with_spec(row.spec)
    }
}

/// A `graphql_apis` row as read, without its specification.
struct StoredApi {
    dataset_name: String,
    tag: String,
    generation: String,
    playground_enabled: bool,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl TryFrom<StoredApi> for GraphqlApiRow {
    type Error = StoreError;

    fn try_from(row: StoredApi) -> Result<Self, StoreError> {
        Ok(Self {
            dataset: decode("graphql_apis.dataset_name", row.dataset_name)?,
            tag: decode("graphql_apis.tag", row.tag)?,
            generation: row.generation,
            playground_enabled: row.playground_enabled,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

impl StoredApi {
    /// The deployed API, with `spec` as stored.
    fn with_spec(self, spec: String) -> Result<DeployedGraphqlApi, StoreError> {
        let spec = RawValue::from_string(spec).map_err(|error| StoreError::InvalidStoredValue {
            column: "graphql_apis.spec",
            value: format!("{}/{}", self.dataset_name, self.tag),
            reason: error.to_string(),
        })?;
        Ok(DeployedGraphqlApi {
            api: self.try_into()?,
            spec,
        })
    }
}
