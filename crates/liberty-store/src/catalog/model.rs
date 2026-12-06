//! The catalog's types: projects, datasets and the resolved handle every
//! document operation takes.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use liberty_core::{
    AclMode, ContentMcpPolicy, DatasetName, DatasetScope, OrganizationId, ProjectId,
};
use time::OffsetDateTime;

use crate::error::StoreError;
use crate::pool::TrackedPool;

/// Projects, datasets and per-user key-value settings
/// ([`Store::catalog`](crate::Store::catalog)). Holds no cached state.
#[derive(Debug, Clone)]
pub struct Catalog {
    pub(crate) pool: TrackedPool,
}

impl Catalog {
    pub(crate) fn new(pool: TrackedPool) -> Self {
        Self { pool }
    }
}

/// Decodes the text of `column` into its typed value (ids, names, ACL
/// modes); a value that does not decode is an error, never skipped.
pub(crate) fn decode<T>(column: &'static str, value: String) -> Result<T, StoreError>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    value
        .parse()
        .map_err(|error: T::Err| StoreError::InvalidStoredValue {
            column,
            reason: error.to_string(),
            value,
        })
}

/// The organization migration `0020_tenancy.sql` creates and gives the
/// projects that existed before tenancy. The dev bootstrap, `liberty seed`
/// and the test harnesses name it for the projects they create, so it must
/// never be deletable (task MN3).
#[expect(
    clippy::expect_used,
    reason = "a literal; the unit test default_organization_is_a_valid_id parses it"
)]
pub static DEFAULT_ORGANIZATION: LazyLock<OrganizationId> = LazyLock::new(|| {
    "default"
        .parse()
        .expect("`default` is a valid organization id")
});

/// A project to create or update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProject {
    /// Its id.
    pub id: ProjectId,
    /// The organization that owns it (set at creation; an update keeps the
    /// stored one).
    pub organization: OrganizationId,
    /// Its display name.
    pub display_name: String,
    /// Feature flags `GET /features` lists.
    pub features: Vec<String>,
}

impl NewProject {
    /// A project without features in [`DEFAULT_ORGANIZATION`]: what the dev
    /// bootstrap, `liberty seed`, the harnesses and the tests create.
    pub fn in_default_organization(id: ProjectId, display_name: impl Into<String>) -> Self {
        Self {
            id,
            organization: DEFAULT_ORGANIZATION.clone(),
            display_name: display_name.into(),
            features: Vec::new(),
        }
    }
}

/// A stored project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    /// Its id.
    pub id: ProjectId,
    /// The organization that owns it.
    pub organization: OrganizationId,
    /// Its display name.
    pub display_name: String,
    /// Feature flags `GET /features` lists.
    pub features: Vec<String>,
    /// Content MCP policy ceiling (`read`, `drafts`, `publish`).
    pub content_mcp_policy: ContentMcpPolicy,
    /// When it was created.
    pub created_at: OffsetDateTime,
}

/// A stored dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetRow {
    /// Its name.
    pub name: DatasetName,
    /// Who may read it anonymously.
    pub acl_mode: AclMode,
    /// Free text.
    pub description: Option<String>,
    /// The id of the user who created it.
    pub created_by: String,
    /// When it was created.
    pub created_at: OffsetDateTime,
}

/// A dataset resolved to its row id: what every document operation takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetHandle {
    /// `datasets.dataset_id`.
    pub id: i32,
    /// The project and name it was resolved from.
    pub scope: DatasetScope,
    /// Who may read it anonymously.
    pub acl_mode: AclMode,
}

#[cfg(test)]
mod tests {
    use super::DEFAULT_ORGANIZATION;

    #[test]
    fn default_organization_is_a_valid_id() {
        assert_eq!(DEFAULT_ORGANIZATION.as_str(), "default");
    }
}
