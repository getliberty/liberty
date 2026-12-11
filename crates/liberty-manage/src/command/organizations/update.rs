//! `org.update`: rename an organization, change its slug, or clear its slug
//! (`slug: null`). Requires at least one changed field. Audit rows record
//! only the organization id and which fields changed, never free text.

use liberty_core::ManagementLimits;
use liberty_store::{ManageCatalog, OrganizationChange, StoreError};

use super::{Summary, Update};
use crate::audit::Fields;
use crate::command::fields::{MetadataUpdate, Updating, checked_name, checked_slug};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Call, ManageTx, Shaped, Validate, target_gone};

impl Update {
    fn checked_change(&self) -> std::result::Result<OrganizationChange<'_>, ValidationError> {
        let name = self
            .name
            .as_deref()
            .map(|name| checked_name(name, "name", ManagementLimits::MAX_ORGANIZATION_NAME_CHARS))
            .transpose()?;
        let slug = match &self.slug {
            None => None,
            Some(None) => Some(None),
            Some(Some(raw)) => Some(Some(checked_slug(raw, "slug")?)),
        };
        Ok(OrganizationChange { name, slug })
    }
}

impl Validate for Update {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        if self.name.is_none() && self.slug.is_none() {
            return Err(ValidationError::Field {
                field: "name",
                reason: "name a change: name, slug or both".to_owned(),
            });
        }
        self.checked_change().map(drop)
    }
}

impl Shaped for Update {
    type Shape = Updating;
}

impl MetadataUpdate for Update {
    fn before(&self) -> Fields {
        Fields::new().with("organizationId", &self.organization)
    }

    fn after(&self) -> Fields {
        self.before()
            .with("nameChanged", &self.name.is_some())
            .with("slugChanged", &self.slug.is_some())
    }

    async fn apply_update(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Summary> {
        let change = self.checked_change()?;
        let row =
            ManageCatalog::update_organization(tx.conn(), call.scope(), &self.organization, change)
                .await
                .map_err(|error| match error {
                    StoreError::OrganizationSlugExists => {
                        Error::Conflict(Conflict::OrganizationSlugExists)
                    }
                    other => target_gone(other),
                })?;
        Ok(Summary::from(row))
    }
}
