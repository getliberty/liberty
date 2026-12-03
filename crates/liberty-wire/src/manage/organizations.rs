//! Organizations as the Sanity CLI reads and writes them (`@sanity/cli` `services/organizations.ts`, API `v2025-05-14`, global
//! host).

use serde::{Deserialize, Serialize};

/// One organization of `GET /organizations`, `GET /organizations/{id}` and
/// `PATCH /organizations/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrganizationSummary {
    /// Its id.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// Its URL slug, if it has one.
    pub slug: Option<String>,
}

/// `POST /organizations`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOrganizationRequest {
    /// The organization's display name.
    pub name: String,
    /// Optional URL slug.
    #[serde(default)]
    pub slug: Option<String>,
    /// Sanity CLI's optional `defaultRoleName`; ignored by Liberty.
    #[serde(default)]
    pub default_role_name: Option<serde_json::Value>,
}

/// `201` body of `POST /organizations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedOrganization {
    /// The generated organization id.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// Its URL slug, if assigned.
    pub slug: Option<String>,
    /// The user id who created it, when created by a person.
    pub created_by_user_id: Option<String>,
    /// Always `null` in Liberty.
    pub default_role_name: Option<String>,
    /// Always empty.
    pub features: Vec<String>,
    /// Always empty on create response; membership is stored in `organization_memberships`.
    pub members: Vec<serde_json::Value>,
    /// RFC 3339 in UTC.
    pub created_at: String,
    /// Equal to `created_at` on creation.
    pub updated_at: String,
}

/// `PATCH /organizations/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOrganizationRequest {
    /// New display name; unchanged when absent.
    #[serde(default)]
    pub name: Option<String>,
    /// New URL slug; unchanged when absent, cleared by `null`.
    #[serde(default, deserialize_with = "present")]
    pub slug: Option<Option<String>>,
    /// Sanity CLI's optional `defaultRoleName`; ignored by Liberty.
    #[serde(default)]
    pub default_role_name: Option<serde_json::Value>,
}

/// `200` body of `DELETE /organizations/{id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedOrganization {
    /// Always `true`.
    pub deleted: bool,
}

impl From<bool> for DeletedOrganization {
    fn from(deleted: bool) -> Self {
        Self { deleted }
    }
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
