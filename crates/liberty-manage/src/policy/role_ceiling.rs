//! [`RoleCeiling`]: which roles a caller may hand out or take away (an
//! invitation, a member's old and new role, a removal, a token, in a
//! project or an organization): never one that holds more than the caller
//! does at the target.
//!
//! A built-in project role is assignable when both of what it holds are
//! within what the caller holds there: its management grants a subset of
//! the caller's ([`Call::held`](crate::Call::held)), and its document
//! permissions (its `liberty_auth::Role` tier's, read from the one role
//! table) a subset of those the caller's own project roles give
//! (decision `2026-12-18-authorization-fixes`). Organization roles give no
//! document permission, so an organization administrator who views a
//! project cannot make anyone an editor there. That makes **Administrator
//! assignable only by an administrator**. A custom role's document grants
//! are not bounded by a subset test, so only an administrator assigns one.
//! Organization roles hold management grants only. Robots need no rule of
//! their own: the pipeline caps their roles with `Role::robot_ceiling`
//! before what they hold is computed. The local operator holds everything.
//! Human review: auth (privilege escalation through management).

use liberty_auth::{BuiltinRole, PermissionSet as DocumentPermissions};

use crate::policy::permission_set::PermissionSet;
use crate::policy::role_permissions::{OrganizationRole, ProjectRole};

/// A project role to assign, by its stored name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssignedRole<'a> {
    /// One of the built-in roles every project has.
    Builtin(ProjectRole),
    /// A role the project defined.
    Custom(&'a str),
}

impl<'a> AssignedRole<'a> {
    /// The role stored as `name`: built-in names are reserved in every
    /// project (`roles` primary key), so any other name is custom.
    pub(crate) fn named(name: &'a str) -> Self {
        BuiltinRole::named(name).map_or(Self::Custom(name), |role| Self::Builtin(role.into()))
    }
}

/// The roles a caller may assign at one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoleCeiling {
    held: PermissionSet,
    documents: DocumentPermissions,
}

impl RoleCeiling {
    /// The ceiling of a caller holding management grants `held` and
    /// document permissions `documents` at the place.
    pub(crate) const fn of(held: PermissionSet, documents: DocumentPermissions) -> Self {
        Self { held, documents }
    }

    /// The management grants the caller holds at the place.
    pub(crate) const fn held(self) -> PermissionSet {
        self.held
    }

    /// The ceiling of the local operator: every role.
    pub(crate) const OPERATOR: Self = Self::of(PermissionSet::ALL, DocumentPermissions::all());

    /// Whether the caller may assign project role `role`.
    pub(crate) fn admits(self, role: AssignedRole<'_>) -> bool {
        let role = match role {
            AssignedRole::Builtin(role) => role,
            AssignedRole::Custom(_) => ProjectRole::Administrator,
        };
        self.admits_grants(role.permissions())
            && role
                .documents()
                .iter()
                .all(|permission| self.documents.contains(permission))
    }

    /// Whether the caller may assign organization role `role` (which holds
    /// management grants only).
    pub(crate) fn admits_organization(self, role: OrganizationRole) -> bool {
        self.admits_grants(role.permissions())
    }

    fn admits_grants(self, needs: PermissionSet) -> bool {
        needs.is_subset_of(self.held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `roles` give at their project: their management grants and
    /// document permissions.
    fn holding(roles: &[ProjectRole]) -> RoleCeiling {
        let mut documents = DocumentPermissions::empty();
        for permission in roles.iter().flat_map(|role| role.documents().iter()) {
            documents.insert(permission);
        }
        let held = roles
            .iter()
            .map(|role| role.permissions())
            .fold(PermissionSet::EMPTY, PermissionSet::union);
        RoleCeiling::of(held, documents)
    }

    fn assignable(ceiling: RoleCeiling) -> Vec<ProjectRole> {
        ProjectRole::ALL
            .iter()
            .copied()
            .filter(|&role| ceiling.admits(AssignedRole::Builtin(role)))
            .collect()
    }

    #[test]
    fn ceiling_admits_only_roles_within_held_grants_and_documents() {
        use ProjectRole::{Administrator, Contributor, Developer, Editor, Viewer};
        assert_eq!(assignable(holding(&[Administrator])), ProjectRole::ALL);
        assert_eq!(
            assignable(holding(&[Developer])),
            [Developer, Editor, Contributor, Viewer],
            "a developer never assigns administrator"
        );
        assert!(!assignable(holding(&[Viewer])).contains(&Developer));
        // Organization administrators hold project member grants but no
        // document permission: they need a project role to assign one, and
        // assign none above it.
        let organization = OrganizationRole::Administrator.permissions();
        let alone = RoleCeiling::of(organization, DocumentPermissions::empty());
        assert_eq!(assignable(alone), []);
        let viewing = holding(&[Viewer]);
        let viewing = RoleCeiling::of(organization.union(viewing.held), viewing.documents);
        assert_eq!(
            assignable(viewing),
            [Contributor, Viewer],
            "a viewer's document permissions bound it"
        );
        assert_eq!(assignable(RoleCeiling::OPERATOR), ProjectRole::ALL);
        let nothing = RoleCeiling::of(PermissionSet::EMPTY, DocumentPermissions::empty());
        assert_eq!(assignable(nothing), []);
    }

    #[test]
    fn only_an_administrator_assigns_a_custom_role() {
        let custom = AssignedRole::named("translator");
        assert_eq!(custom, AssignedRole::Custom("translator"));
        assert!(holding(&[ProjectRole::Administrator]).admits(custom));
        assert!(RoleCeiling::OPERATOR.admits(custom));
        for role in [ProjectRole::Developer, ProjectRole::Editor] {
            assert!(!holding(&[role]).admits(custom), "{role:?}");
        }
        assert_eq!(
            AssignedRole::named("administrator"),
            AssignedRole::Builtin(ProjectRole::Administrator)
        );
    }

    #[test]
    fn organization_roles_compare_grants_only() {
        let admin = RoleCeiling::of(
            OrganizationRole::Administrator.permissions(),
            DocumentPermissions::empty(),
        );
        assert!(admin.admits_organization(OrganizationRole::Administrator));
        let member = RoleCeiling::of(
            OrganizationRole::Member.permissions(),
            DocumentPermissions::empty(),
        );
        assert!(member.admits_organization(OrganizationRole::Member));
        assert!(!member.admits_organization(OrganizationRole::Administrator));
    }
}
