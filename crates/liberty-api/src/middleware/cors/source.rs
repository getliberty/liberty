//! [`OriginSource`]: where [`ProjectOrigins`](super::ProjectOrigins) reads
//! the stored origins, a port so the cache is tested without a database;
//! [`Store`] is its one adapter (`Catalog::project_cors`,
//! `Catalog::cors_generations`).

use futures_util::future::BoxFuture;
use liberty_core::ProjectId;
use liberty_store::{CorsGeneration, ProjectCors, Store, StoreError};

/// The stored CORS origins of projects.
pub(crate) trait OriginSource: Send + Sync + 'static {
    /// The origins of `project` and their generation; `None` when there
    /// is no such project.
    fn load<'a>(
        &'a self,
        project: &'a ProjectId,
    ) -> BoxFuture<'a, Result<Option<ProjectCors>, StoreError>>;

    /// The current generation of each existing project among `projects`.
    fn generations<'a>(
        &'a self,
        projects: &'a [ProjectId],
    ) -> BoxFuture<'a, Result<Vec<(ProjectId, CorsGeneration)>, StoreError>>;
}

impl OriginSource for Store {
    fn load<'a>(
        &'a self,
        project: &'a ProjectId,
    ) -> BoxFuture<'a, Result<Option<ProjectCors>, StoreError>> {
        Box::pin(async move { self.catalog().project_cors(project).await })
    }

    fn generations<'a>(
        &'a self,
        projects: &'a [ProjectId],
    ) -> BoxFuture<'a, Result<Vec<(ProjectId, CorsGeneration)>, StoreError>> {
        Box::pin(async move { self.catalog().cors_generations(projects).await })
    }
}
