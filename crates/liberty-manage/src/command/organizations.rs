//! Organizations (`org.*`): the inputs and reads here, and each change
//! (`create`, `update`, `delete`) in a file of its own.

mod create;
mod delete;
mod update;

use liberty_core::{ManagementLimits, OrganizationId};
use liberty_store::{ManageCatalog, OrganizationRow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::fields::{SLUG_PATTERN, present};
use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// `org.list`: organizations the principal can read directly.
#[derive(Default, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Resume after the last organization id returned. Repeat until the page is empty.
    pub after: Option<OrganizationId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<std::num::NonZeroU8>,
}

/// `org.get`: one organization.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {
    /// The organization.
    pub organization: OrganizationId,
}

/// `org.create`: a new organization (instance administrators).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// Human-readable name: not blank, at most 80 characters; stored without
    /// surrounding spaces.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_ORGANIZATION_NAME_CHARS))]
    pub name: String,
    /// Optional URL slug (`[a-z0-9]`, single hyphens between segments, at most
    /// 64 characters).
    #[serde(default)]
    #[schemars(
        length(min = 1, max = ManagementLimits::MAX_ORGANIZATION_SLUG_CHARS),
        pattern(SLUG_PATTERN)
    )]
    pub slug: Option<String>,
}

/// `org.update`: rename an organization, change its slug, or clear its slug.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Update {
    /// The organization.
    pub organization: OrganizationId,
    /// New display name; unchanged when absent.
    #[serde(default)]
    #[schemars(length(min = 1, max = ManagementLimits::MAX_ORGANIZATION_NAME_CHARS))]
    pub name: Option<String>,
    /// New URL slug; unchanged when absent, cleared by `null`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Option<String>",
        length(min = 1, max = ManagementLimits::MAX_ORGANIZATION_SLUG_CHARS),
        pattern(SLUG_PATTERN)
    )]
    pub slug: Option<Option<String>>,
}

/// `org.delete`: delete an empty organization (never `default`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The organization.
    pub organization: OrganizationId,
}

/// A created organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    /// Its id, name and slug.
    #[serde(flatten)]
    pub organization: Summary,
    /// When it was created, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// The person who created it, as its first administrator; absent when a
    /// robot or the local operator created it.
    #[schemars(with = "Option<super::fields::Creator>")]
    pub creator: Option<super::org_members::Summary>,
}

/// Discovery fields shared by the organization list and lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Summary {
    /// Stable organization id.
    pub id: OrganizationId,
    /// Human-readable name.
    pub name: String,
    /// URL slug, if assigned.
    pub slug: Option<String>,
}

impl From<OrganizationRow> for Summary {
    fn from(row: OrganizationRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            slug: row.slug,
        }
    }
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::organization_page(
            tx.conn(),
            call.scope(),
            call.list_filter(|members| members.organization_filter(Self::FILTER)),
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(rows.into_iter().map(Summary::from).collect())
    }
}

impl ReadCommand for Get {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        ManageCatalog::organization(tx.conn(), call.scope(), &self.organization)
            .await
            .map(Summary::from)
            .map_err(Into::into)
    }
}
