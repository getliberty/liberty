//! [`PermissionSet`]: a set of grants as one bit per (resource, action),
//! so a check is one load and a mask, and a union is twelve ORs.

use crate::policy::permission::{Action, Resource, ResourcePermission};

const RESOURCES: usize = Resource::ALL.len();

const _: () = assert!(
    Action::ALL.len() <= u16::BITS as usize,
    "actions fit in a u16 mask"
);

/// A set of [`ResourcePermission`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PermissionSet([u16; RESOURCES]);

impl PermissionSet {
    /// No grants.
    pub const EMPTY: Self = Self([0; RESOURCES]);

    /// Every grant: what the local operator holds.
    pub const ALL: Self = Self([u16::MAX; RESOURCES]);

    /// The grants `rows` list: each resource with its actions.
    pub const fn of(rows: &[(Resource, &[Action])]) -> Self {
        let mut masks = [0; RESOURCES];
        let mut row = 0;
        while row < rows.len() {
            let (resource, actions) = rows[row];
            let mut action = 0;
            while action < actions.len() {
                masks[resource as usize] |= bit(actions[action]);
                action += 1;
            }
            row += 1;
        }
        Self(masks)
    }

    /// Whether the set holds `permission`.
    pub const fn contains(&self, permission: ResourcePermission) -> bool {
        self.0[permission.resource as usize] & bit(permission.action) != 0
    }

    /// Every grant of `self` and of `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        let mut masks = self.0;
        let mut resource = 0;
        while resource < RESOURCES {
            masks[resource] |= other.0[resource];
            resource += 1;
        }
        Self(masks)
    }

    /// Whether every grant of `self` is in `other`.
    pub(crate) const fn is_subset_of(self, other: Self) -> bool {
        let mut resource = 0;
        while resource < RESOURCES {
            if self.0[resource] & !other.0[resource] != 0 {
                return false;
            }
            resource += 1;
        }
        true
    }

    /// The grants of one resource.
    pub fn actions(&self, resource: Resource) -> impl Iterator<Item = Action> + '_ {
        Action::ALL
            .iter()
            .copied()
            .filter(move |&action| self.contains(ResourcePermission { resource, action }))
    }
}

const fn bit(action: Action) -> u16 {
    1 << action as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_exactly_the_listed_grants() {
        let set = PermissionSet::of(&[(Resource::ProjectCors, &[Action::Read, Action::Delete])]);
        let cors = |action| ResourcePermission {
            resource: Resource::ProjectCors,
            action,
        };
        assert!(set.contains(cors(Action::Read)) && set.contains(cors(Action::Delete)));
        assert!(!set.contains(cors(Action::Create)));
        assert!(!set.contains(ResourcePermission {
            resource: Resource::Project,
            action: Action::Read,
        }));
        let both = set.union(PermissionSet::of(&[(
            Resource::ProjectCors,
            &[Action::Create],
        )]));
        assert_eq!(
            both.actions(Resource::ProjectCors).collect::<Vec<_>>(),
            [Action::Read, Action::Create, Action::Delete]
        );
        assert!(set.is_subset_of(both) && !both.is_subset_of(set));
        assert!(PermissionSet::EMPTY.is_subset_of(set) && set.is_subset_of(PermissionSet::ALL));
    }
}
