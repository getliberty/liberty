//! Idempotent addon setup: what Studio's racing `POST /comments/<ds>/setup`
//! calls need (the hosted API answers a repeat with the same 200; fixture
//! `comments-setup`).

use liberty_core::{DatasetName, DatasetScope};

use super::{AddonProfile, Addons};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;

impl Addons<'_> {
    /// [`Addons::setup`], except that a parent which already has an addon of
    /// `profile` yields that addon's name instead of
    /// [`StoreError::AddonLimitExceeded`] (a sequential repeat or the loser
    /// of a race).
    pub async fn ensure(
        &self,
        parent: &DatasetHandle,
        profile: AddonProfile,
        created_by: &str,
    ) -> Result<DatasetName, StoreError> {
        match self.setup(parent, profile, created_by).await {
            Ok(row) => Ok(row.name),
            Err(StoreError::AddonLimitExceeded { .. }) => self.existing(parent, profile).await,
            Err(other) => Err(other),
        }
    }

    /// The name of the live addon of `profile` for `parent`, by two indexed
    /// lookups (the derived name, then its profile). The name is derived
    /// from the parent, so only an addon made by [`Addons::setup`] has it;
    /// [`StoreError::AddonLimitExceeded`] when it vanished since the refusal.
    async fn existing(
        &self,
        parent: &DatasetHandle,
        profile: AddonProfile,
    ) -> Result<DatasetName, StoreError> {
        let gone = || StoreError::AddonLimitExceeded {
            parent: parent.scope.clone(),
            profile,
        };
        let name = profile
            .dataset_name(&parent.scope.dataset)
            .map_err(|reason| StoreError::InvalidAddonDatasetName {
                parent: parent.scope.clone(),
                reason,
            })?;
        let scope = DatasetScope {
            project: parent.scope.project.clone(),
            dataset: name.clone(),
        };
        let handle = match self.catalog.resolve(&scope).await {
            Ok(handle) => handle,
            Err(StoreError::DatasetNotFound(_)) => return Err(gone()),
            Err(other) => return Err(other),
        };
        match self.profile_by_id(handle.id).await? {
            Some(found) if found == profile => Ok(name),
            _ => Err(gone()),
        }
    }
}
