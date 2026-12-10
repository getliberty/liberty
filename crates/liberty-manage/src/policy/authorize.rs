//! Authorization: whether a caller's standing at a target meets a
//! command's [`Requirement`] (its catalog row), and the least built-in role
//! whose holder alone would meet it, so a front end can name what a refused
//! caller lacks. One check ([`meets`]) serves both. Pure.

use crate::catalog::{Requirement, TargetLevel};
use crate::error::{Error, Result};
use crate::policy::permission_set::PermissionSet;
use crate::policy::role_permissions::{OrganizationRole, ProjectRole};

/// What a caller holds at a target it can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing<'a> {
    /// The local operator: every grant. Only a `CallContext::local_cli`
    /// call has it, so only on the `liberty` CLI.
    Operator,
    /// A user or robot.
    Member {
        /// Whether it administers the instance.
        instance_admin: bool,
        /// Its grants at the target.
        held: PermissionSet,
        /// Data-plane permissions come only from the named project.
        project: Option<&'a liberty_core::ProjectId>,
        memberships: &'a crate::Memberships,
    },
    /// One built-in role held alone at the target, and nothing else: what
    /// [`least_role`] asks of each role.
    Sole(SoleRole),
}

/// A built-in role, at the level it is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoleRole {
    /// A project role, held directly on the target's project.
    Project(ProjectRole),
    /// An organization role, held on the target's organization.
    Organization(OrganizationRole),
}

impl Standing<'_> {
    fn held(self) -> PermissionSet {
        match self {
            Self::Operator => PermissionSet::ALL,
            Self::Member { held, .. } => held,
            Self::Sole(SoleRole::Project(role)) => role.permissions(),
            Self::Sole(SoleRole::Organization(role)) => role.permissions(),
        }
    }

    fn may_in_project(self, permission: liberty_auth::ProjectPermission) -> bool {
        match self {
            Self::Operator => true,
            Self::Member {
                project,
                memberships,
                ..
            } => memberships.may_in_project(project, permission),
            Self::Sole(SoleRole::Project(role)) => role.may_in_project(permission),
            Self::Sole(SoleRole::Organization(_)) => false,
        }
    }

    const fn instance_admin(self) -> bool {
        match self {
            Self::Operator => true,
            Self::Member { instance_admin, .. } => instance_admin,
            Self::Sole(_) => false,
        }
    }
}

/// Whether `standing` meets `requires`: the one requirement check.
///
/// `FilterByGrant` and `Holder` pass here: the command itself filters its
/// list by grant, or checks the credential it was given.
pub(crate) fn meets(requires: Requirement, standing: Standing<'_>) -> bool {
    if matches!(standing, Standing::Operator) {
        return true;
    }
    match requires {
        Requirement::ProjectPermission(permission) => standing.may_in_project(permission),
        Requirement::Grant(permission) => standing.held().contains(permission),
        Requirement::InstanceAdmin(_) => standing.instance_admin(),
        Requirement::FilterByGrant(_) | Requirement::Holder => true,
        Requirement::LocalOperator | Requirement::ContentRead | Requirement::ContentWrite(_) => {
            false
        }
    }
}

/// `Ok` when `standing` meets `requires`.
pub(crate) fn authorize(requires: Requirement, standing: Standing<'_>) -> Result<()> {
    if meets(requires, standing) {
        Ok(())
    } else {
        Err(Error::Forbidden { missing: requires })
    }
}

/// The least built-in role whose holder alone meets `requires` at a target
/// of `level`: project roles first (a project's own roles, viewer upwards),
/// then organization roles (member upwards), whose project grants hold on
/// every project of the organization. `None` when no role does: instance
/// administration, the local operator, content access. O(roles).
pub(crate) fn least_role(requires: Requirement, level: TargetLevel) -> Option<SoleRole> {
    let project_roles: &[ProjectRole] = match level {
        TargetLevel::Project | TargetLevel::Dataset => ProjectRole::ALL,
        TargetLevel::Organization | TargetLevel::Instance => &[],
    };
    let candidates = project_roles
        .iter()
        .rev()
        .map(|&role| SoleRole::Project(role))
        .chain(
            OrganizationRole::ALL
                .iter()
                .rev()
                .map(|&role| SoleRole::Organization(role)),
        );
    candidates
        .into_iter()
        .find(|&candidate| meets(requires, Standing::Sole(candidate)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Action::{Delete, Read};
    use crate::policy::Resource::{
        OrganizationMembers, ProjectCors, ProjectDatasets, ProjectMembers,
    };
    use crate::policy::{Action, Resource, ResourcePermission};

    const fn grant(resource: Resource, action: Action) -> Requirement {
        Requirement::Grant(ResourcePermission { resource, action })
    }

    fn least(requires: Requirement, level: TargetLevel) -> Option<SoleRole> {
        least_role(requires, level)
    }

    #[test]
    fn the_least_role_is_the_lowest_one_whose_grants_meet_the_requirement() {
        let project = TargetLevel::Project;
        assert_eq!(
            least(grant(ProjectDatasets, Read), project),
            Some(SoleRole::Project(ProjectRole::Viewer))
        );
        assert_eq!(
            least(grant(ProjectCors, Read), project),
            Some(SoleRole::Project(ProjectRole::Developer))
        );
        assert_eq!(
            least(grant(ProjectMembers, Delete), project),
            Some(SoleRole::Project(ProjectRole::Administrator))
        );
        assert_eq!(
            least(grant(OrganizationMembers, Read), TargetLevel::Organization),
            Some(SoleRole::Organization(OrganizationRole::Administrator))
        );
    }

    #[test]
    fn data_plane_permissions_need_a_project_role_and_no_role_grants_the_rest() {
        let schemas =
            Requirement::ProjectPermission(liberty_auth::ProjectPermission::ManageSchemas);
        assert!(matches!(
            least(schemas, TargetLevel::Dataset),
            Some(SoleRole::Project(_))
        ));
        assert_eq!(least(schemas, TargetLevel::Organization), None);
        let audit = Requirement::InstanceAdmin(Read);
        assert_eq!(least(audit, TargetLevel::Instance), None);
        assert_eq!(
            least(Requirement::LocalOperator, TargetLevel::Project),
            None
        );
    }
}
