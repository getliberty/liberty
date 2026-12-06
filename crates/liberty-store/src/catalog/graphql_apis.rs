//! Deployed GraphQL APIs on the data-plane [`Catalog`], delegating to the
//! management catalog's statements (`manage/graphql_apis.rs`) with a
//! one-project scope (identical to `catalog/datasets.rs`). Reads only:
//! deploys and undeploys run as management commands (`graphql.deploy`,
//! `graphql.undeploy`).

use liberty_core::{DatasetScope, GraphqlTag, ProjectId};

use super::Catalog;
use crate::error::StoreError;
use crate::manage::{DeployedGraphqlApi, GraphqlApiRow, ManageCatalog};

impl Catalog {
    /// The deployed GraphQL APIs of `project`'s live datasets, by dataset and
    /// tag; [`StoreError::ProjectNotFound`] when the project is absent.
    pub async fn graphql_apis(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<GraphqlApiRow>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::graphql_apis_in(&mut conn, &[project.as_ref()], project).await
    }

    /// The deployed GraphQL API at `dataset` and `tag`, with its specification;
    /// [`StoreError::GraphqlApiNotFound`] when none is deployed there or its
    /// dataset is deleted.
    pub async fn graphql_api(
        &self,
        dataset: &DatasetScope,
        tag: &GraphqlTag,
    ) -> Result<DeployedGraphqlApi, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::graphql_api_in(&mut conn, &[dataset.project.as_ref()], dataset, tag).await
    }
}
