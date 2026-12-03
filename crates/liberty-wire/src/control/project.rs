//! `ProjectData` (`GET /projects`, `GET /projects/{id}`) includes the owning
//! organization. The deprecated Studio host is always null.

use liberty_core::{OrganizationId, ProjectId, Timestamp};
use serde::{Deserialize, Serialize};

use super::user::RoleRef;

/// A role as Studio's request-permission dialog reads it (INV#32).
/// This is the unpaged project list, separate from the robot Access API.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUserRole {
    /// Owning project.
    pub project_id: ProjectId,
    /// The role's stable name and human-readable title.
    #[serde(flatten)]
    pub role: RoleRef,
    /// What this role allows.
    pub description: String,
    /// Whether this role is project-defined.
    pub is_custom: bool,
    /// Whether Studio may request this role for a person.
    pub applies_to_users: bool,
}

/// A project as Studio's project store reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wire shape Studio reads has these four flags"
)]
pub struct ProjectData {
    /// The project id.
    pub id: ProjectId,
    /// The display name.
    pub display_name: String,
    /// Deprecated in Sanity; always `null`.
    pub studio_host: Option<String>,
    /// Always `false`.
    pub is_blocked: bool,
    /// Always `false`.
    pub is_disabled: bool,
    /// Always `false`.
    pub is_disabled_by_user: bool,
    /// Always empty.
    pub metadata: ProjectMetadata,
    /// Always `false`.
    pub activity_feed_enabled: bool,
    /// RFC 3339.
    pub created_at: Timestamp,
    /// RFC 3339.
    pub updated_at: Timestamp,
    /// Owning organization, if any.
    pub organization_id: Option<OrganizationId>,
    /// The members the caller may see (the caller).
    pub members: Vec<ProjectMember>,
    /// The project's feature flags.
    pub features: Vec<String>,
    /// Always 0.
    pub pending_invites: u32,
}

/// `metadata`: no color or external studio host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMetadata {}

/// One entry of `members[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMember {
    /// The user id.
    pub id: String,
    /// RFC 3339.
    pub created_at: Timestamp,
    /// RFC 3339.
    pub updated_at: Timestamp,
    /// Whether this member is the caller.
    pub is_current_user: bool,
    /// Whether this member is a robot token.
    pub is_robot: bool,
    /// The role name.
    pub role: String,
    /// The roles.
    pub roles: Vec<RoleRef>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn project_data_round_trips_studio_field_names() {
        let value = json!({
            "id": "p1", "displayName": "P1", "studioHost": null, "isBlocked": false,
            "isDisabled": false, "isDisabledByUser": false, "metadata": {},
            "activityFeedEnabled": false, "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z", "organizationId": null,
            "members": [{"id": "u1", "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z", "isCurrentUser": true, "isRobot": false,
                "role": "administrator",
                "roles": [{"name": "administrator", "title": "Administrator"}]}],
            "features": [], "pendingInvites": 0
        });
        let project: ProjectData = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&project).unwrap(), value);
    }
}
