//! [`CollaborationStoreHandle`]: a typed handle for an organization's
//! collaboration store, statically disjoint from [`DatasetHandle`].

use liberty_core::{AclMode, DatasetScope, OrganizationId};

use crate::catalog::DatasetHandle;
use crate::error::StoreError;

/// A resolved organization collaboration store (`public.collaboration_stores`),
/// whose `dataset_id` is strictly negative (`<= -1`) and therefore disjoint
/// from every content or addon dataset in `public.datasets` (`>= 1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollaborationStoreHandle {
    organization: OrganizationId,
    id: i32,
}

impl CollaborationStoreHandle {
    /// Constructs a handle from a stored row, enforcing the negative-id domain
    /// invariant so a content dataset id can never masquerade as a
    /// collaboration store.
    pub(crate) fn from_stored(organization: OrganizationId, id: i32) -> Result<Self, StoreError> {
        if id >= 0 {
            return Err(StoreError::InvalidStoredValue {
                column: "collaboration_stores.dataset_id",
                value: id.to_string(),
                reason: "collaboration store dataset_id must be negative".to_owned(),
            });
        }
        Ok(Self { organization, id })
    }

    /// The negative `dataset_id` stored in `public.collaboration_stores`.
    pub const fn id(&self) -> i32 {
        self.id
    }

    /// The organization that owns this collaboration store.
    pub fn organization(&self) -> &OrganizationId {
        &self.organization
    }

    /// Adapts this handle into a private [`DatasetHandle`] carrying `scope`
    /// for subsystems that key on `DatasetHandle::id` (`liberty-listen`,
    /// `Store::commit`). Callers must always pair it with a tenant-scoped
    /// [`ReadAccess`](crate::ReadAccess).
    pub fn dataset_handle(&self, scope: &DatasetScope) -> DatasetHandle {
        DatasetHandle {
            id: self.id,
            scope: scope.clone(),
            acl_mode: AclMode::Private,
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::OrganizationId;

    use super::*;

    #[test]
    fn rejects_non_negative_dataset_ids() {
        let org: OrganizationId = "org-1".parse().unwrap();
        assert!(CollaborationStoreHandle::from_stored(org.clone(), 0).is_err());
        assert!(CollaborationStoreHandle::from_stored(org.clone(), 1).is_err());
        let ok = CollaborationStoreHandle::from_stored(org.clone(), -1).unwrap();
        assert_eq!(ok.id(), -1);
        assert_eq!(ok.organization(), &org);
    }
}
