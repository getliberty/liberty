//! Check grants against the published administrator permissions.

use std::collections::BTreeSet;

use liberty_manage::{
    Action, OrganizationRole, PermissionSet, ProjectRole, Resource, ResourcePermission,
};

const PERMISSIONS: &str = include_str!("../../../../docs/research/permissions.md");

type Grants = BTreeSet<(&'static str, &'static str)>;

fn grants(set: PermissionSet) -> Grants {
    Resource::ALL
        .iter()
        .flat_map(|&resource| {
            set.actions(resource)
                .map(move |action| (resource.name(), action.name()))
        })
        .collect()
}

/// `(resource, action)` pairs of `text` that Liberty serves.
fn served(resource: &str, actions: &str) -> Grants {
    let Ok(resource) = resource.parse::<Resource>() else {
        return Grants::new();
    };
    actions
        .split(',')
        .map(|action| {
            let action: Action = action.trim().parse().unwrap_or_else(|e| panic!("{e}"));
            (resource.name(), action.name())
        })
        .collect()
}

/// Project administrator grants: `| `sanity.x` | read, update |`.
fn quoted_project_administrator() -> Grants {
    PERMISSIONS
        .lines()
        .skip_while(|line| !line.starts_with("| Permission"))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .flat_map(|line| {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            served(cells[1].trim_matches('`'), cells[2])
        })
        .collect()
}

/// The prose after "Organization administrator:", up to "(plus".
fn quoted_organization_administrator() -> Grants {
    let section = PERMISSIONS;
    let start = section
        .find("Organization administrator:")
        .expect("org admin")
        + 27;
    let prose = &section[start..start + section[start..].find("(plus").expect("(plus")];
    prose
        .split(';')
        .flat_map(|clause| {
            let clause = clause.trim().replace('\n', " ");
            let (resource, actions) = clause[1..].split_once('`').expect("`resource` actions");
            served(resource, actions).into_iter().collect::<Vec<_>>()
        })
        .collect()
}

fn pair(resource: Resource, action: Action) -> (&'static str, &'static str) {
    (resource.name(), action.name())
}

#[test]
fn builtin_role_table_matches_documented_permissions() {
    let administrator = grants(ProjectRole::Administrator.permissions());
    assert_eq!(administrator, quoted_project_administrator());
    assert_eq!(
        grants(OrganizationRole::Administrator.permissions()),
        quoted_organization_administrator()
    );

    // A developer keeps members `invite` and `update` (follow-up F2 of
    // 2026-12-18-owner-decisions-resolved): the role ceiling bars it from
    // giving administrator.
    let mut developer = administrator.clone();
    for (resource, action) in [
        (Resource::ProjectMembers, Action::Delete),
        (Resource::ProjectRoles, Action::Create),
        (Resource::ProjectRoles, Action::Update),
        (Resource::ProjectRoles, Action::Delete),
        (Resource::Project, Action::Delete),
    ] {
        assert!(developer.remove(&pair(resource, action)));
    }
    assert_eq!(grants(ProjectRole::Developer.permissions()), developer);

    let reader: Grants = [
        Resource::Project,
        Resource::ProjectMembers,
        Resource::ProjectRoles,
        Resource::ProjectDatasets,
    ]
    .into_iter()
    .map(|resource| pair(resource, Action::Read))
    .collect();
    // The editor's "can modify existing datasets" (`datasets/update`, which
    // sets `aclMode`) waits for fixture `mgmt-builtin-roles`: least
    // privilege, it reads them.
    for role in [
        ProjectRole::Editor,
        ProjectRole::Contributor,
        ProjectRole::Viewer,
    ] {
        assert_eq!(grants(role.permissions()), reader, "{role:?}");
    }

    assert!(
        OrganizationRole::Member
            .permissions()
            .contains(ResourcePermission {
                resource: Resource::Organization,
                action: Action::Read,
            })
    );
    for role in ProjectRole::ALL {
        assert_eq!(role.name().parse::<ProjectRole>(), Ok(*role));
    }
}

/// The management roles are the built-in roles, one to one and in the
/// same order: their names come from `liberty_auth::BuiltinRole` only.
#[test]
fn project_roles_are_the_builtin_roles() {
    use liberty_auth::BuiltinRole;
    let builtin: Vec<_> = ProjectRole::ALL.iter().map(|role| role.builtin()).collect();
    assert_eq!(builtin, BuiltinRole::ALL);
    for role in BuiltinRole::ALL {
        assert_eq!(ProjectRole::from(role).builtin(), role);
        assert_eq!(role.name().parse::<ProjectRole>(), Ok(role.into()));
    }
    assert!("owner".parse::<ProjectRole>().is_err());
}

#[test]
fn management_and_direct_project_infrastructure_permissions_agree() {
    use liberty_auth::{ProjectPermission, Role};
    for &role in ProjectRole::ALL {
        let direct = Role::from_membership(role.name()).unwrap();
        for (resource, action, permission) in [
            (
                Resource::ProjectDatasets,
                Action::Create,
                ProjectPermission::ManageDatasets,
            ),
            (
                Resource::ProjectDatasets,
                Action::Update,
                ProjectPermission::ManageDatasets,
            ),
            (
                Resource::ProjectDatasets,
                Action::Delete,
                ProjectPermission::ManageDatasets,
            ),
            (
                Resource::ProjectGraphql,
                Action::Manage,
                ProjectPermission::ManageGraphql,
            ),
        ] {
            assert_eq!(
                role.permissions()
                    .contains(ResourcePermission { resource, action }),
                direct.may_in_project(permission),
                "{role:?} {resource:?} {action:?}"
            );
        }
    }
}
