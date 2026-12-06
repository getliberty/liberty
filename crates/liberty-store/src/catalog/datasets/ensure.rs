//! [`Catalog::ensure_dataset`]: get-or-create one dataset, the one
//! implementation `liberty seed` and `liberty import` share. A dataset a
//! concurrent command creates in between counts as existing.

use liberty_core::{AclMode, DatasetScope};

use crate::catalog::{Catalog, DatasetHandle};
use crate::error::StoreError;

/// Whether [`Catalog::ensure_dataset`] found the dataset or created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatasetOrigin {
    /// It existed (or a concurrent command created it first).
    Existing,
    /// This call created it.
    Created,
}

impl Catalog {
    /// The dataset `scope` names, created with `acl` (recorded as created
    /// by `created_by`) when missing. [`StoreError::ProjectNotFound`] when
    /// the project does not exist: projects are the caller's to create.
    ///
    /// Complexity: one unique-index lookup; when missing, one insert
    /// transaction and a second lookup.
    pub async fn ensure_dataset(
        &self,
        scope: &DatasetScope,
        acl: AclMode,
        created_by: &str,
    ) -> Result<(DatasetHandle, DatasetOrigin), StoreError> {
        match self.resolve(scope).await {
            Ok(ds) => return Ok((ds, DatasetOrigin::Existing)),
            Err(StoreError::DatasetNotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let origin = match self.create_dataset(scope, acl, None, created_by).await {
            Ok(_) => DatasetOrigin::Created,
            Err(StoreError::DatasetExists(_)) => DatasetOrigin::Existing,
            Err(error) => return Err(error),
        };
        Ok((self.resolve(scope).await?, origin))
    }
}
