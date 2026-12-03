//! Project creation as the Sanity CLI sends and reads it
//! (`@sanity/cli` `services/projects.ts`
//! `createProject`, API `v2025-05-14`, global host): `projects create` and
//! `init` post a [`CreateProjectRequest`] and read only
//! `projectId || id` of the [`CreatedProject`] answer.

use liberty_core::{OrganizationId, ProjectId, Timestamp};
use serde::{Deserialize, Serialize};

use crate::control::project::{ProjectMember, ProjectMetadata};

/// `POST /projects`. The CLI always sends `displayName` and `metadata`;
/// `organizationId` unless the caller chose none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectRequest {
    /// The project's name.
    pub display_name: String,
    /// The organization to create it in. Sanity creates a new organization
    /// without one; Liberty does not.
    #[serde(default)]
    pub organization_id: Option<String>,
    /// A project id of the caller's choosing (Sanity: 5 to 16 characters).
    /// Liberty always generates one.
    #[serde(default)]
    pub id: Option<String>,
    /// Integration metadata (`{integration: "cli"}`); Liberty stores
    /// none.
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    /// Whether to allow Studio's development origin (`http://localhost:3333`,
    /// with credentials) from the start. Sanity's default: `true`.
    #[serde(default = "default_cors_origin")]
    pub create_default_cors_origin: bool,
}

/// [`CreateProjectRequest::create_default_cors_origin`]'s default.
const fn default_cors_origin() -> bool {
    true
}

/// The `201` body: the project as `GET /projects/<p>` shows its fields,
/// with the creator as its one member. unverified: settle with fixture
/// `mgmt-project-create-answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedProject {
    /// The generated project id.
    pub id: ProjectId,
    /// The name, as stored.
    pub display_name: String,
    /// The owning organization.
    pub organization_id: OrganizationId,
    /// Always empty.
    pub metadata: ProjectMetadata,
    /// RFC 3339 in UTC.
    pub created_at: Timestamp,
    /// The same as `created_at`.
    pub updated_at: Timestamp,
    /// The person who created it, as its administrator; empty when a
    /// robot created it.
    pub members: Vec<ProjectMember>,
}

/// `PATCH /projects/{project}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectRequest {
    /// The project's new display name.
    pub display_name: String,
}

/// `200` body of `PATCH /projects/{project}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatedProject {
    /// The project id.
    pub id: ProjectId,
    /// Its owning organization.
    pub organization_id: OrganizationId,
    /// Its updated display name.
    pub display_name: String,
}

/// `200` body of `DELETE /projects/{project}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedProject {
    /// Always `true`.
    pub deleted: bool,
}

impl From<bool> for DeletedProject {
    fn from(deleted: bool) -> Self {
        Self { deleted }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cli_body_decodes_and_extra_fields_are_named() {
        let body = json!({"displayName": "Blog", "organizationId": "o1",
                          "metadata": {"integration": "cli"}});
        let request: CreateProjectRequest = serde_json::from_value(body).unwrap();
        assert_eq!(
            (
                request.display_name.as_str(),
                request.organization_id.as_deref()
            ),
            ("Blog", Some("o1"))
        );
        assert_eq!(request.id, None);
        let custom: CreateProjectRequest =
            serde_json::from_value(json!({"displayName": "B", "id": "mine1"})).unwrap();
        assert_eq!(custom.id.as_deref(), Some("mine1"));
        assert!(request.create_default_cors_origin, "Sanity's default");
        let declined: CreateProjectRequest =
            serde_json::from_value(json!({"displayName": "B", "createDefaultCorsOrigin": false}))
                .unwrap();
        assert!(!declined.create_default_cors_origin);
    }
}
