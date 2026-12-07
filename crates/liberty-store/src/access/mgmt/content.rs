//! Direct project membership for content operations. Resolve one principal
//! and role set in one snapshot, without loading credentials or expanding
//! organization and instance grants. Human review required for auth.

use liberty_core::{ProjectId, RobotId, Timestamp, UserId};

use super::ResolvedPrincipal;
use crate::access::AccessCatalog;
use crate::error::StoreError;

/// The active member and raw role names the content role parser needs.
pub enum DirectProjectMember {
    /// An enabled user's membership in this project.
    User {
        /// The account ID.
        id: UserId,
        /// Display name.
        name: String,
        /// Login email.
        email: String,
        /// Direct role, possibly a custom role.
        role: String,
    },
    /// A robot's direct project roles, in stored precedence tie-break order.
    Robot {
        /// The robot ID before content-user namespacing.
        id: RobotId,
        /// Robot display name.
        label: String,
        /// Unmodified role names, including custom roles.
        roles: Vec<String>,
    },
}

impl AccessCatalog<'_> {
    /// One indexed lookup for a direct, active project member. No match
    /// includes disabled users, expired robots and indirect access only.
    pub async fn direct_project_member(
        &self,
        principal: ResolvedPrincipal,
        project: &ProjectId,
        now: Timestamp,
    ) -> Result<Option<DirectProjectMember>, StoreError> {
        match principal {
            ResolvedPrincipal::User(id) => {
                let row = sqlx::query!(
                    "SELECT u.name, u.email, m.role_name
                     FROM public.memberships m
                     JOIN public.users u USING (user_id)
                     WHERE m.project_id = $1 AND m.user_id = $2 AND u.disabled_at IS NULL",
                    project.as_str(),
                    id.as_str(),
                )
                .fetch_optional(self.pool)
                .await?;
                Ok(row.map(|member| DirectProjectMember::User {
                    id,
                    name: member.name,
                    email: member.email,
                    role: member.role_name,
                }))
            }
            ResolvedPrincipal::Robot(id) => {
                let row = sqlx::query!(
                    "SELECT r.label, m.role_names
                     FROM public.robot_memberships m
                     JOIN public.robots r USING (robot_id)
                     WHERE m.resource_type = 'project' AND m.resource_id = $1
                       AND m.robot_id = $2 AND (r.expires_at IS NULL OR r.expires_at > $3)",
                    project.as_str(),
                    id.as_str(),
                    now.to_offset_date_time(),
                )
                .fetch_optional(self.pool)
                .await?;
                Ok(row.map(|member| DirectProjectMember::Robot {
                    id,
                    label: member.label,
                    roles: member.role_names,
                }))
            }
        }
    }
}
