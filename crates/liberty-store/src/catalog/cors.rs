//! The CORS reads of the API's per-project origin cache: unscoped by
//! design (the data plane decides CORS for any project host it serves;
//! management changes origins through `ManageCatalog`). One project's
//! origins with their generation on a miss, and the generations of every
//! cached project per revalidation: an index lookup per project.

use liberty_core::ProjectId;

use super::Catalog;
use crate::error::StoreError;
use crate::manage::{CorsGeneration, ManageCatalog, ProjectCors};

impl Catalog {
    /// The origins of `project` and their generation; `None` when there is
    /// no such project.
    pub async fn project_cors(
        &self,
        project: &ProjectId,
    ) -> Result<Option<ProjectCors>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        match ManageCatalog::cors_among(&mut conn, &[project.as_ref()], project).await {
            Ok(cors) => Ok(Some(cors)),
            Err(StoreError::ProjectNotFound) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// The CORS generation of each stored project among `projects`; a
    /// project that does not exist is left out.
    pub async fn cors_generations(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<(ProjectId, CorsGeneration)>, StoreError> {
        self.project_generations(projects, |_, cors| CorsGeneration::new(cors))
            .await
    }
}
