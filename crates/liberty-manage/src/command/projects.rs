//! Projects (`project.*`): the inputs and the reads here, the changes in
//! one file each (`create`, `update`, `delete`), and the console's project
//! home (`overview`).

mod content_policy;
mod create;
mod delete;
mod overview;
mod update;

pub use overview::{
    Bounded, DatasetActivity, MemberCounts, ProjectOverview, ProjectStorage, WebhookHealth,
};

use liberty_core::{ContentMcpPolicy, ManagementLimits, OrganizationId, ProjectId};
use liberty_store::{ManageCatalog, ProjectRow, StoreError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// `project.list`: the projects the principal can see.
#[derive(Default, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Resume after the last project id returned. Repeat until the page is empty.
    pub after: Option<ProjectId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<std::num::NonZeroU8>,
}

/// Directly joined projects for a linked user, including custom roles.
/// These are candidates for consent. Listing them grants no content access.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(with = "List")]
pub(crate) struct Choices(List);

/// `project.get`: one project.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {
    /// The project.
    pub project: ProjectId,
}

/// `project.overview`: a project at a glance (the console's home page):
/// its most recently committed datasets, its people, its API tokens and its
/// webhook delivery, each shown only to a caller who may list it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Overview {
    /// The project.
    pub project: ProjectId,
}

/// `project.create`: a new project in an organization, under a generated
/// id. A user who creates one becomes its administrator in the same
/// transaction; a robot or the local operator joins nothing.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The organization.
    pub organization: OrganizationId,
    /// Human-readable name: not blank, at most 80 characters; stored
    /// without surrounding spaces.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_PROJECT_NAME_CHARS))]
    pub display_name: String,
    /// Whether the project starts with Studio's development origin
    /// (`http://localhost:3333`, credentials allowed) as an allowed CORS
    /// origin, so `sanity dev` works without `sanity cors add`. Defaults
    /// to `true`, as Sanity's `createDefaultCorsOrigin`.
    #[serde(default = "default_cors_origin")]
    pub create_default_cors_origin: bool,
}

/// [`Create::create_default_cors_origin`]'s default.
const fn default_cors_origin() -> bool {
    true
}

/// `project.update`: rename a project.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Update {
    /// The project.
    pub project: ProjectId,
    /// New human-readable name: not blank, at most 80 characters; stored
    /// without surrounding spaces.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_PROJECT_NAME_CHARS))]
    pub display_name: String,
}

/// `project.delete`: delete a project once its datasets are deleted and purged.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The project.
    pub project: ProjectId,
}

/// `project.content_policy.set`: set the project's Content MCP ceiling
/// (`read`, `drafts`, or `publish`). Lowering takes effect on the next call;
/// raising does not widen existing remote OAuth grants without new consent.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetContentPolicy {
    /// The project.
    pub project: ProjectId,
    /// Maximum level of Content MCP tools allowed (`read`, `drafts`, or `publish`).
    pub policy: ContentMcpPolicy,
}

/// A created project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    /// Its id, organization and name.
    #[serde(flatten)]
    pub project: Summary,
    /// When it was created, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// The person who created it, as its first member, and the role they
    /// hold (administrator); absent when a robot or the local operator
    /// created it.
    #[schemars(with = "Option<super::fields::Creator>")]
    pub creator: Option<super::members::Summary>,
}

/// Discovery fields shared by the project list and lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Stable project id.
    pub id: ProjectId,
    /// The owning organization, visible through project membership.
    pub organization_id: OrganizationId,
    /// Human-readable name.
    pub display_name: String,
    /// Maximum level of Content MCP tools allowed (`read`, `drafts`, or `publish`).
    pub content_mcp_policy: ContentMcpPolicy,
}

impl Summary {
    /// Scope resolution and lookup are separate statements. Refuse an
    /// ownership change between them instead of revealing a foreign owner.
    pub(crate) fn scoped(call: &Call<'_>, row: ProjectRow) -> Result<Self, StoreError> {
        if call
            .scope()
            .project(&row.id)
            .is_none_or(|p| p.organization != row.organization)
        {
            return Err(StoreError::ProjectNotFound);
        }
        Ok(Self {
            id: row.id,
            organization_id: row.organization,
            display_name: row.display_name,
            content_mcp_policy: row.content_mcp_policy,
        })
    }
}

/// One grant-filtered page, then O(log projects) per
/// returned project to verify the owner against the sorted scope.
impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        self.page(
            call,
            tx,
            call.list_filter(|members| members.project_filter(Self::FILTER)),
        )
        .await
        .map_err(Into::into)
    }
}

impl ReadCommand for Choices {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        // Linked discovery already scoped the call to direct memberships.
        Ok(self.0.page(call, tx, |_| true).await?)
    }
}

impl List {
    async fn page(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        allows: impl Fn(&liberty_store::ScopedProject) -> bool,
    ) -> Result<Vec<Summary>, StoreError> {
        let rows = ManageCatalog::project_page(
            tx.conn(),
            call.scope(),
            allows,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        rows.into_iter()
            .map(|row| Summary::scoped(call, row))
            .collect()
    }
}

impl ReadCommand for Get {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let row = ManageCatalog::project(tx.conn(), call.scope(), &self.project).await?;
        Ok(Summary::scoped(call, row)?)
    }
}
