//! The dataset write routes' established wire answers to a refused
//! command ([`DatasetAnswers`]), kept as clients have always seen them.

use liberty_core::{DatasetName, DatasetScope, ProjectId};
use liberty_manage::{Conflict, Error, Missing};
use liberty_store::StoreError;

use crate::error::ApiError;
use crate::framework::Answers;

/// The dataset routes' established answers (oracle `dataset-create-delete`):
/// a taken name is 400 `Dataset "<name>" already exists`, and a target the
/// pipeline does not find is `missing`.
pub(super) struct DatasetAnswers {
    scope: DatasetScope,
    missing: NotFound,
}

/// What a dataset route says is missing when the pipeline finds no target.
#[derive(Clone, Copy)]
pub(super) enum NotFound {
    /// `SIO-404-PNF`: create and delete (a missing dataset is no refusal).
    Project,
    /// `Dataset not found`: edit.
    Dataset,
}

impl DatasetAnswers {
    pub(super) fn new(project: &ProjectId, dataset: &DatasetName, missing: NotFound) -> Self {
        Self {
            scope: DatasetScope {
                project: project.clone(),
                dataset: dataset.clone(),
            },
            missing,
        }
    }
}

impl Answers for DatasetAnswers {
    fn answer(&self, error: Error) -> Result<ApiError, Error> {
        match error {
            Error::Conflict(Conflict::DatasetExists) => {
                Ok(StoreError::DatasetExists(self.scope.clone()).into())
            }
            Error::NotFound(Missing::Target(_)) => Ok(match self.missing {
                NotFound::Project => ApiError::ProjectNotFound,
                NotFound::Dataset => ApiError::DatasetNotFound(self.scope.clone()),
            }),
            other => Err(other),
        }
    }
}
