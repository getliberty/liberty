//! `org.delete`: deletes an empty organization through the shared [`Removal`]
//! shape (locks `FOR UPDATE`, checks `default` and child projects/collaboration
//! data in both dry-run and apply, confirms against creation instant on
//! CLI/MCP, then deletes). Human review: auth, lock order, destructive delete.

use liberty_store::{DEFAULT_ORGANIZATION, ManageCatalog, OrganizationDeleteBlocker, StoreError};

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
    const MISSING: Error = Error::NotFound(Missing::Target(TargetLevel::Organization));

    fn removes(&self) -> Subject {
        Subject::Organization(self.organization.clone())
    }

    fn removed(&self, _held: Option<&()>) -> Change {
        Change::deleted(Fields::new().with("organizationId", &self.organization))
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<i64>> {
        ManageCatalog::lock_organization_for_delete(tx.conn(), call.scope(), &self.organization)
            .await
            .map_err(target_gone)
    }

    fn created_at(locked: &i64) -> i64 {
        *locked
    }

    async fn check(&self, call: &Call<'_>, tx: &mut ManageTx, _locked: &i64) -> Result<()> {
        if self.organization == *DEFAULT_ORGANIZATION {
            return Err(Error::Conflict(Conflict::DefaultOrganization));
        }
        match ManageCatalog::organization_delete_blocker(
            tx.conn(),
            call.scope(),
            &self.organization,
        )
        .await
        .map_err(target_gone)?
        {
            None => Ok(()),
            Some(OrganizationDeleteBlocker::HasProjects) => {
                Err(Error::Conflict(Conflict::OrganizationHasProjects))
            }
            Some(OrganizationDeleteBlocker::HasCollaborationData) => {
                Err(Error::Conflict(Conflict::OrganizationHasCollaborationData))
            }
        }
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        ManageCatalog::delete_organization(tx.conn(), call.scope(), &self.organization)
            .await
            .map_err(|error| match error {
                StoreError::OrganizationNotEmpty => {
                    Error::Conflict(Conflict::OrganizationHasProjects)
                }
                other => target_gone(other),
            })
    }
}
