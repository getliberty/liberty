//! `org.create`: a new organization created by an instance administrator or
//! the local operator, under a generated id (`o` + 8 of `a-z0-9`). A human
//! creator becomes the organization's first administrator in the same
//! transaction; a robot or the local operator joins nothing. Audit rows hold
//! only ids and role names, never the free-text name or slug.
//! Human review: instance-admin standing and creator membership.

use futures_util::future::BoxFuture;
use liberty_core::{ManagementLimits, Timestamp, UserId};
use liberty_store::{FirstMember, ManageCatalog, OrganizationDraft, OrganizationRow, StoreError};

use super::{Create, Created, Summary};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command;
use crate::command::fields::{checked_name, checked_slug, user_creator};
use crate::command::org_members;
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::policy::OrganizationRole;
use crate::service::{Applied, Call, Handler, ManageTx, Validate};

const CREATOR_ROLE: OrganizationRole = OrganizationRole::Administrator;

impl Create {
    fn checked_name(&self) -> std::result::Result<&str, ValidationError> {
        checked_name(
            &self.name,
            "name",
            ManagementLimits::MAX_ORGANIZATION_NAME_CHARS,
        )
    }

    fn checked_slug(&self) -> std::result::Result<Option<&str>, ValidationError> {
        self.slug
            .as_deref()
            .map(|slug| checked_slug(slug, "slug"))
            .transpose()
    }

    fn described(&self, administrator: Option<&UserId>) -> Fields {
        let mut fields = Fields::new().with("hasSlug", &self.slug.is_some());
        if let Some(user) = administrator {
            fields = fields
                .with("administrator", user)
                .with("role", &CREATOR_ROLE);
        }
        fields
    }
}

impl Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.checked_name()?;
        self.checked_slug().map(drop)
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(self.described(None)))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Created>>> {
        Box::pin(async move {
            let administrator = user_creator(call);
            let draft = OrganizationDraft {
                name: self.checked_name()?,
                slug: self.checked_slug()?,
                first_member: administrator.as_ref().map(|user| FirstMember {
                    user,
                    role_name: CREATOR_ROLE.name(),
                }),
            };
            let row = ManageCatalog::create_organization(tx.conn(), call.scope(), &draft)
                .await
                .map_err(|error| match error {
                    StoreError::OrganizationSlugExists => {
                        Error::Conflict(Conflict::OrganizationSlugExists)
                    }
                    other => other.into(),
                })?;
            let change =
                Change::created(self.described(administrator.as_ref()).with("id", &row.id));
            let creator = administrator.map(|user_id| org_members::Summary {
                user_id,
                role_name: CREATOR_ROLE.name().to_owned(),
            });
            Ok(Applied {
                output: created(row, creator)?,
                change,
            })
        })
    }
}

fn created(row: OrganizationRow, creator: Option<org_members::Summary>) -> Result<Created> {
    let at =
        Timestamp::try_from(row.created_at).map_err(|error| StoreError::InvalidStoredValue {
            column: "organizations.created_at",
            value: row.id.to_string(),
            reason: error.to_string(),
        })?;
    Ok(Created {
        organization: Summary::from(row),
        created_at: at.event_text(),
        creator,
    })
}
