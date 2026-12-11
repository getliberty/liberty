//! `project.delete`: deletes a project once its datasets and asset claims have
//! been deleted and purged, through the shared [`Removal`] shape (locks
//! `FOR UPDATE` after the pipeline's `organization → project` tenant lock,
//! refuses live or purging datasets in both dry-run and apply, confirms
//! against creation instant on CLI/MCP, then deletes).
//! Human review: auth, lock order, destructive delete.

use liberty_store::{ManageCatalog, ProjectDeleteBlocker, StoreError};

use super::Delete;
use crate::audit::{Change, Fields, Subject};
use crate::catalog::TargetLevel;
use crate::error::{Conflict, Error, Missing, Result};
use crate::service::{Call, ManageTx, Removal, Removing, Shaped, target_gone};

impl Shaped for Delete {
    type Shape = Removing;
}

impl Removal for Delete {
    type Locked = i64;
    type Held = ();
    const MISSING: Error = Error::NotFound(Missing::Target(TargetLevel::Project));

    fn removes(&self) -> Subject {
        Subject::Project(self.project.clone())
    }

    fn removed(&self, _held: Option<&()>) -> Change {
        Change::deleted(Fields::new().with("projectId", &self.project))
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<i64>> {
        ManageCatalog::lock_project_for_delete(tx.conn(), call.scope(), &self.project)
            .await
            .map_err(target_gone)
    }

    fn created_at(locked: &i64) -> i64 {
        *locked
    }

    async fn check(&self, call: &Call<'_>, tx: &mut ManageTx, _locked: &i64) -> Result<()> {
        match ManageCatalog::project_delete_blocker(tx.conn(), call.scope(), &self.project)
            .await
            .map_err(target_gone)?
        {
            None => Ok(()),
            Some(ProjectDeleteBlocker::HasLiveDatasets) => {
                Err(Error::Conflict(Conflict::ProjectHasDatasets))
            }
            Some(ProjectDeleteBlocker::DatasetsPurging) => {
                Err(Error::Conflict(Conflict::ProjectDatasetsPurging))
            }
        }
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        ManageCatalog::delete_project(tx.conn(), call.scope(), &self.project)
            .await
            .map_err(|error| match error {
                StoreError::ProjectNotEmpty => Error::Conflict(Conflict::ProjectHasDatasets),
                other => target_gone(other),
            })
    }
}
