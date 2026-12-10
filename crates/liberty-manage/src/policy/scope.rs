//! A principal's [`Memberships`]: the roles it holds, which give the store
//! its [`ScopeGrants`] (ids and standing: the store owns the visibility
//! rules, `liberty-store/src/manage/grants.rs`) and give authorization
//! what the principal holds at an admitted target. Roles stay here, ids
//! and visibility there: one home each.

use std::collections::{HashMap, HashSet};

use liberty_core::{OrganizationId, ProjectId};
use liberty_store::{OrganizationGrant, OrganizationStanding, ScopeGrants};

use crate::policy::role_permissions::{OrganizationRole, ProjectRole};
use crate::policy::{PermissionSet, ResourcePermission, RoleCeiling, UnknownPermissionName};
use crate::principal::Principal;
use crate::tenancy::Admitted;

/// Every membership of one principal, read once per call (task MF2 reads
/// them from the store).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memberships {
    /// Whether the principal administers the Liberty instance.
    pub instance_admin: bool,
    /// Its organization memberships.
    pub organizations: Vec<OrganizationMembership>,
    /// Its project memberships.
    pub projects: Vec<ProjectMembership>,
}

/// The roles a principal holds in one organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationMembership {
    /// The organization.
    pub organization: OrganizationId,
    /// Its roles there (a user has one, a robot may have several).
    pub roles: Vec<OrganizationRole>,
}

/// The roles a principal holds in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMembership {
    /// The project.
    pub project: ProjectId,
    /// Its roles there.
    pub roles: Vec<ProjectRole>,
}

impl Memberships {
    /// A custom document role is a membership even when it grants no
    /// built-in management permissions.
    pub(crate) fn has_standing(&self) -> bool {
        self.instance_admin || !self.organizations.is_empty() || !self.projects.is_empty()
    }

    /// Independent callers of the store adapter also need the ceiling.
    /// Applying it again to an already capped role leaves that role alone.
    pub(crate) fn effective_for(mut self, principal: &Principal) -> crate::error::Result<Self> {
        if matches!(principal, Principal::Robot(_)) {
            for role in self.projects.iter_mut().flat_map(|m| &mut m.roles) {
                if let Some(tier) = liberty_auth::Role::robot_ceiling(role.name()) {
                    *role = tier
                        .name()
                        .parse()
                        .map_err(|error: UnknownPermissionName| {
                            liberty_store::StoreError::InvalidStoredValue {
                                column: "robot_memberships.role_names",
                                value: tier.name().to_owned(),
                                reason: error.to_string(),
                            }
                        })?;
                }
            }
        }
        Ok(self)
    }

    /// What both `self` and `bound` give: in each tenant the roles both
    /// hold there (a tenant left without one is no membership), and
    /// instance administration only when both have it. Re-reading a caller
    /// admitted with `bound` never widens it. O(memberships²), a handful.
    pub(crate) fn within(mut self, bound: &Self) -> Self {
        self.instance_admin &= bound.instance_admin;
        for member in &mut self.organizations {
            let allowed = bound
                .organizations
                .iter()
                .filter(|b| b.organization == member.organization);
            let allowed: Vec<_> = allowed.flat_map(|b| &b.roles).collect();
            member.roles.retain(|role| allowed.contains(&role));
        }
        self.organizations.retain(|member| !member.roles.is_empty());
        for member in &mut self.projects {
            let allowed = bound
                .projects
                .iter()
                .filter(|b| b.project == member.project);
            let allowed: Vec<_> = allowed.flat_map(|b| &b.roles).collect();
            member.roles.retain(|role| allowed.contains(&role));
        }
        self.projects.retain(|member| !member.roles.is_empty());
        self
    }

    /// What the store resolves the scope from: an organization
    /// administrator role makes the standing `Administrator`, any other
    /// role `Member`.
    pub(crate) fn scope_grants(&self) -> ScopeGrants {
        let standing = |roles: &[OrganizationRole]| {
            if roles.contains(&OrganizationRole::Administrator) {
                OrganizationStanding::Administrator
            } else {
                OrganizationStanding::Member
            }
        };
        ScopeGrants {
            instance: self.instance_admin,
            organizations: self
                .organizations
                .iter()
                .map(|member| OrganizationGrant {
                    organization: member.organization.clone(),
                    standing: standing(&member.roles),
                })
                .collect(),
            projects: self.projects.iter().map(|m| m.project.clone()).collect(),
        }
    }

    /// What the principal holds at `admitted`: the grants of its roles in
    /// the target's organization (whose `sanity.project*` grants hold on
    /// every project of it), then in the target's project.
    pub(crate) fn held_at(&self, admitted: &Admitted<'_>) -> PermissionSet {
        let organization = admitted.organization.map(|o| &o.id);
        self.held_in(organization, admitted.project.map(|p| &p.id))
    }

    /// The role ceiling the principal holds in `project` of `organization`:
    /// the grants [`held_at`](Self::held_at) gives there and the document
    /// permissions of its direct roles. O(roles).
    pub(crate) fn ceiling_in(
        &self,
        organization: &OrganizationId,
        project: &ProjectId,
    ) -> RoleCeiling {
        let held = self.held_in(Some(organization), Some(project));
        RoleCeiling::of(held, self.documents_at(Some(project)))
    }

    fn held_in(
        &self,
        organization: Option<&OrganizationId>,
        project: Option<&ProjectId>,
    ) -> PermissionSet {
        let organization_roles = self
            .organization_grants()
            .filter_map(|(id, grants)| (Some(id) == organization).then_some(grants));
        let project_roles = self
            .project_grants()
            .filter_map(|(id, grants)| (Some(id) == project).then_some(grants));
        organization_roles
            .chain(project_roles)
            .fold(PermissionSet::EMPTY, PermissionSet::union)
    }

    /// The document permissions the principal's direct roles in `project`
    /// give there; organization roles give none, as on the HTTP data plane.
    /// O(roles).
    pub(crate) fn documents_at(&self, project: Option<&ProjectId>) -> liberty_auth::PermissionSet {
        let mut documents = liberty_auth::PermissionSet::empty();
        let roles = self
            .projects
            .iter()
            .filter(|m| Some(&m.project) == project)
            .flat_map(|m| &m.roles);
        for permission in roles.flat_map(|role| role.documents().iter()) {
            documents.insert(permission);
        }
        documents
    }

    /// HTTP project permissions are direct. Neither organization grants nor
    /// the ability to enumerate all projects can stand in for membership.
    pub(crate) fn may_in_project(
        &self,
        project: Option<&ProjectId>,
        permission: liberty_auth::ProjectPermission,
    ) -> bool {
        self.projects
            .iter()
            .filter(|m| Some(&m.project) == project)
            .flat_map(|m| &m.roles)
            .any(|role| role.may_in_project(permission))
    }

    fn organization_grants(&self) -> impl Iterator<Item = (&OrganizationId, PermissionSet)> {
        self.organizations.iter().flat_map(|m| {
            m.roles
                .iter()
                .map(|role| (&m.organization, role.permissions()))
        })
    }

    fn project_grants(&self) -> impl Iterator<Item = (&ProjectId, PermissionSet)> {
        self.projects
            .iter()
            .flat_map(|m| m.roles.iter().map(|role| (&m.project, role.permissions())))
    }

    /// Aggregate each membership once when a caller needs every resource
    /// on every tenant. The same role grants as `held_at`, indexed by id.
    /// Expected O(roles) time and O(memberships) space.
    pub(crate) fn indexed_grants(
        &self,
    ) -> impl Fn(&OrganizationId, Option<&ProjectId>) -> PermissionSet {
        let organizations = index(self.organization_grants());
        let projects = index(self.project_grants());
        move |owner, project| {
            let inherited = organizations
                .get(owner)
                .copied()
                .unwrap_or(PermissionSet::EMPTY);
            let direct = project
                .and_then(|id| projects.get(id))
                .copied()
                .unwrap_or(PermissionSet::EMPTY);
            inherited.union(direct)
        }
    }

    /// Index only organization grants. Project roles never grant access to the owner.
    pub(crate) fn organization_filter(
        &self,
        grant: ResourcePermission,
    ) -> impl Fn(&OrganizationId) -> bool {
        let organizations: HashSet<_> = self
            .organization_grants()
            .filter_map(|(id, held)| held.contains(grant).then_some(id))
            .collect();
        move |id| organizations.contains(id)
    }

    /// The same grant union as `held_at`, indexed for a whole list. Expected
    /// O(roles + projects) time, O(granting memberships) borrowed ids.
    pub(crate) fn project_filter(
        &self,
        grant: ResourcePermission,
    ) -> impl Fn(&liberty_store::ScopedProject) -> bool {
        let organization_allows = self.organization_filter(grant);
        let projects: HashSet<_> = self
            .project_grants()
            .filter_map(|(id, held)| held.contains(grant).then_some(id))
            .collect();
        move |row| projects.contains(&row.id) || organization_allows(&row.organization)
    }
}

fn index<'a, K: Eq + std::hash::Hash>(
    grants: impl Iterator<Item = (&'a K, PermissionSet)>,
) -> HashMap<&'a K, PermissionSet> {
    let mut by_id = HashMap::new();
    for (id, permissions) in grants {
        let held = by_id.entry(id).or_insert(PermissionSet::EMPTY);
        *held = held.union(permissions);
    }
    by_id
}
