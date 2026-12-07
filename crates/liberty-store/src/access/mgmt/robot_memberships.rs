//! Robot memberships (`public.robot_memberships`, migration `0024_access.sql`;
//! task MF2). Human review: auth.

use crate::pool::{MapQueryExt as _, ScalarQueryExt as _, TrackedPool};
use liberty_core::RobotId;

use crate::access::error::AccessError;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_check_violation, is_foreign_key_violation};

/// Resource scope kind for a robot manager or membership (`project` or
/// `organization`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RobotResourceKind {
    /// A single project (`projects.project_id`).
    Project,
    /// An organization (`organizations.organization_id`).
    Organization,
}

impl RobotResourceKind {
    /// The database text spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Organization => "organization",
        }
    }

    pub(super) fn parse(column: &'static str, raw: &str) -> Result<Self, StoreError> {
        match raw {
            "project" => Ok(Self::Project),
            "organization" => Ok(Self::Organization),
            _ => Err(StoreError::InvalidStoredValue {
                column,
                value: raw.to_owned(),
                reason: "expected 'project' or 'organization'".to_owned(),
            }),
        }
    }
}

/// Robot membership operations on
/// [`AccessCatalog::robot_memberships`](crate::AccessCatalog::robot_memberships).
#[derive(Debug, Clone, Copy)]
pub struct RobotMemberships<'c> {
    pool: &'c TrackedPool,
}

/// One resource membership row of a robot (`public.robot_memberships`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRobotMembership {
    /// The robot holding these roles.
    pub robot_id: RobotId,
    /// Whether the target resource is a project or an organization.
    pub resource_type: RobotResourceKind,
    /// Target project or organization id.
    pub resource_id: String,
    /// Non-empty list of role names granted on the resource.
    pub role_names: Vec<String>,
}

struct RobotMembershipRow {
    robot_id: String,
    resource_type: String,
    resource_id: String,
    role_names: Vec<String>,
}

impl TryFrom<RobotMembershipRow> for StoredRobotMembership {
    type Error = StoreError;

    fn try_from(row: RobotMembershipRow) -> Result<Self, StoreError> {
        Ok(Self {
            robot_id: decode("robot_memberships.robot_id", row.robot_id)?,
            resource_type: RobotResourceKind::parse(
                "robot_memberships.resource_type",
                &row.resource_type,
            )?,
            resource_id: row.resource_id,
            role_names: row.role_names,
        })
    }
}

impl<'c> RobotMemberships<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// Inserts or replaces a robot's roles on `(resource_type, resource_id)`.
    /// Rejects empty slices, empty role strings, and duplicate role names
    /// before touching PostgreSQL, and maps missing robot/project/organization
    /// references to typed [`AccessError`] variants. Locks the project (every
    /// project of an organization, in id order) before the membership, as
    /// member commands do (`liberty_sql.lock_access_projects`, migration
    /// 0116).
    pub async fn upsert(
        &self,
        robot_id: &RobotId,
        resource_type: RobotResourceKind,
        resource_id: &str,
        role_names: &[&str],
    ) -> Result<StoredRobotMembership, AccessError> {
        validate_role_names(role_names)?;
        let row = sqlx::query_as!(
            RobotMembershipRow,
            "WITH locked AS (SELECT liberty_sql.lock_access_projects(
                 CASE WHEN $2 = 'project' THEN ARRAY[$3] ELSE '{}' END,
                 CASE WHEN $2 = 'organization' THEN ARRAY[$3] ELSE '{}' END))
             INSERT INTO public.robot_memberships (robot_id, resource_type, resource_id, role_names)
             SELECT $1, $2, $3, $4::text[] FROM locked
             ON CONFLICT (robot_id, resource_type, resource_id)
             DO UPDATE SET role_names = EXCLUDED.role_names
             RETURNING robot_id, resource_type, resource_id, role_names",
            robot_id.as_str(),
            resource_type.as_str(),
            resource_id,
            role_names as &[&str],
        )
        .fetch_one(self.pool)
        .await
        .map_err(|error| map_upsert_error(error, robot_id, resource_id))?;
        Ok(StoredRobotMembership::try_from(row)?)
    }

    /// Lists every membership held by `robot_id`, ordered by resource.
    pub async fn list_for_robot(
        &self,
        robot_id: &RobotId,
    ) -> Result<Vec<StoredRobotMembership>, StoreError> {
        sqlx::query_as!(
            RobotMembershipRow,
            "SELECT robot_id, resource_type, resource_id, role_names
             FROM public.robot_memberships
             WHERE robot_id = $1
             ORDER BY resource_type, resource_id",
            robot_id.as_str(),
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Lists every robot membership targeting `(resource_type, resource_id)`
    /// (`robot_memberships_resource` index).
    pub async fn list_for_resource(
        &self,
        resource_type: RobotResourceKind,
        resource_id: &str,
    ) -> Result<Vec<StoredRobotMembership>, StoreError> {
        sqlx::query_as!(
            RobotMembershipRow,
            "SELECT robot_id, resource_type, resource_id, role_names
             FROM public.robot_memberships
             WHERE resource_type = $1 AND resource_id = $2
             ORDER BY robot_id",
            resource_type.as_str(),
            resource_id,
        )
        .fetch_decoded_all(self.pool)
        .await
    }

    /// Removes one membership row; returns whether a row was deleted. Locks
    /// the projects first, as [`Self::upsert`] does.
    pub async fn remove(
        &self,
        robot_id: &RobotId,
        resource_type: RobotResourceKind,
        resource_id: &str,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar!(
            "WITH locked AS (SELECT liberty_sql.lock_access_projects(
                 CASE WHEN $2 = 'project' THEN ARRAY[$3] ELSE '{}' END,
                 CASE WHEN $2 = 'organization' THEN ARRAY[$3] ELSE '{}' END))
             DELETE FROM public.robot_memberships rm USING locked
             WHERE rm.robot_id = $1 AND rm.resource_type = $2 AND rm.resource_id = $3
             RETURNING rm.robot_id",
            robot_id.as_str(),
            resource_type.as_str(),
            resource_id,
        )
        .fetch_exists(self.pool)
        .await
    }
}

fn validate_role_names(role_names: &[&str]) -> Result<(), AccessError> {
    if role_names.is_empty() {
        return Err(AccessError::EmptyRobotRoles);
    }
    let mut seen = std::collections::HashSet::with_capacity(role_names.len());
    for &role in role_names {
        if role.is_empty() {
            return Err(AccessError::EmptyRobotRoleName);
        }
        if !seen.insert(role) {
            return Err(AccessError::DuplicateRobotRole(role.to_owned()));
        }
    }
    Ok(())
}

fn map_upsert_error(error: sqlx::Error, robot_id: &RobotId, resource_id: &str) -> AccessError {
    if is_foreign_key_violation(&error) {
        match constraint_name(&error) {
            Some("robot_memberships_robot_id_fkey") => {
                return AccessError::RobotNotFound(robot_id.clone());
            }
            Some("robot_memberships_project_fkey") => {
                if let Ok(project) = resource_id.parse() {
                    return AccessError::ProjectNotFound(project);
                }
            }
            Some("robot_memberships_organization_fkey") => {
                if let Ok(org) = resource_id.parse() {
                    return AccessError::OrganizationNotFound(org);
                }
            }
            _ => {}
        }
    }
    if is_check_violation(&error)
        && constraint_name(&error) == Some("robot_memberships_role_names_check")
    {
        return AccessError::EmptyRobotRoles;
    }
    AccessError::from(error)
}
