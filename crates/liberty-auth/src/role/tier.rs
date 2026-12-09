//! [`Role`]: a caller's project role and what it may do, by permission type:
//! its dataset [`Permission`]s (what `/acl` lists; until per-role GROQ
//! grants, M5, they hold for every document of every dataset) and its
//! [`ProjectPermission`]s (changing the project itself, never listed by
//! `/acl`). Human review: auth.

use std::str::FromStr;

use liberty_store::StoreError;

use super::{BuiltinRole, parse_stored_role};
use crate::grants::{Permission, RoleName};

/// A project role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// No credentials.
    Anonymous,
    /// Reads documents and their history.
    Viewer,
    /// Reads, creates and changes documents, and reads their history.
    Editor,
    /// Edits content and manages datasets, GraphQL and workspace manifests.
    Developer,
    /// Full access to the project.
    Administrator,
}

/// What a role may do to the project itself (not to its documents).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::IntoStaticStr)]
pub enum ProjectPermission {
    /// Create and delete datasets and change their settings.
    #[strum(serialize = "manage datasets")]
    ManageDatasets,
    /// Deploy, validate and undeploy GraphQL APIs.
    #[strum(serialize = "manage graphql")]
    ManageGraphql,
    /// Read, deploy and remove workspace schema manifests.
    #[strum(serialize = "manage workspace schemas")]
    ManageSchemas,
    /// Inspect project operational history in the isolated Console.
    #[strum(serialize = "inspect project telemetry")]
    InspectTelemetry,
}

impl ProjectPermission {
    /// A name for error messages.
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

use Permission::{Create, History, Read, Update};

const EDITOR_PERMISSIONS: &[Permission] = &[Read, Create, Update, History];

/// One row of [`ROLES`].
struct RoleRow {
    name: &'static str,
    title: &'static str,
    dataset: &'static [Permission],
}

/// Each role: its wire name, title and permissions. Every name except
/// `anonymous`, which no token holds, is a [`BuiltinRole`]'s (the one home
/// of the names), seeded by `schema/current.sql` (checked: `tests`).
const ROLES: [RoleRow; 5] = [
    RoleRow {
        name: "anonymous",
        title: "Anonymous",
        dataset: &[],
    },
    RoleRow {
        name: BuiltinRole::Viewer.name(),
        title: BuiltinRole::Viewer.title(),
        dataset: &[Read, History],
    },
    RoleRow {
        name: BuiltinRole::Editor.name(),
        title: BuiltinRole::Editor.title(),
        dataset: EDITOR_PERMISSIONS,
    },
    RoleRow {
        name: BuiltinRole::Developer.name(),
        title: BuiltinRole::Developer.title(),
        dataset: EDITOR_PERMISSIONS,
    },
    RoleRow {
        name: BuiltinRole::Administrator.name(),
        title: BuiltinRole::Administrator.title(),
        dataset: Permission::ALL,
    },
];

impl Role {
    const fn row(self) -> &'static RoleRow {
        let index = match self {
            Self::Anonymous => 0,
            Self::Viewer => 1,
            Self::Editor => 2,
            Self::Developer => 3,
            Self::Administrator => 4,
        };
        &ROLES[index]
    }

    /// Resolve a stored membership to its project permission tier, using
    /// the same built-in and custom role mapping as HTTP authentication.
    pub fn from_membership(name: &str) -> Result<Self, StoreError> {
        parse_stored_role("role", name).map(|row| row.role)
    }

    /// The wire name (`roles[].name`, `role`).
    pub const fn name(self) -> &'static str {
        self.row().name
    }

    /// The wire title (`roles[].title`).
    pub const fn title(self) -> &'static str {
        self.row().title
    }

    /// What the role may do to documents, in the order Sanity lists
    /// permissions.
    pub const fn permissions(self) -> &'static [Permission] {
        self.row().dataset
    }

    /// Whether the role holds `permission`.
    pub fn may(self, permission: Permission) -> bool {
        self.permissions().contains(&permission)
    }

    /// Whether the role may do `permission` to the project.
    pub const fn may_in_project(self, permission: ProjectPermission) -> bool {
        match permission {
            ProjectPermission::InspectTelemetry => matches!(self, Self::Administrator),
            ProjectPermission::ManageDatasets
            | ProjectPermission::ManageGraphql
            | ProjectPermission::ManageSchemas => {
                matches!(self, Self::Developer | Self::Administrator)
            }
        }
    }

    /// Override a named project role only where robot grants are narrower.
    /// Keep every other name intact, including custom document roles.
    pub fn robot_ceiling(name: &str) -> Option<Self> {
        (name == Self::Developer.name()).then_some(Self::Editor)
    }

    /// The matching [`BuiltinRole`] for this tier, or `None` for
    /// [`Role::Anonymous`].
    pub(crate) const fn builtin(self) -> Option<BuiltinRole> {
        match self {
            Self::Anonymous => None,
            Self::Viewer => Some(BuiltinRole::Viewer),
            Self::Editor => Some(BuiltinRole::Editor),
            Self::Developer => Some(BuiltinRole::Developer),
            Self::Administrator => Some(BuiltinRole::Administrator),
        }
    }

    /// This role's validated [`RoleName`], or `None` for [`Role::Anonymous`].
    pub fn role_name(self) -> Option<RoleName> {
        self.builtin().map(BuiltinRole::role_name)
    }
}

/// A role name no token can hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown role {0:?}: use administrator, editor or viewer")]
pub struct UnknownRole(pub String);

/// Parses the role of a token: `administrator`, `editor` or `viewer`.
/// `anonymous` is refused (it is the absence of a token).
impl FromStr for Role {
    type Err = UnknownRole;

    fn from_str(name: &str) -> Result<Self, UnknownRole> {
        BuiltinRole::named(name)
            .filter(|role| role.applies_to_robots())
            .map(BuiltinRole::tier)
            .ok_or_else(|| UnknownRole(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ROLES: [Role; 5] = [
        Role::Anonymous,
        Role::Viewer,
        Role::Editor,
        Role::Developer,
        Role::Administrator,
    ];

    #[test]
    fn the_table_is_in_variant_order() {
        for (index, role) in ALL_ROLES.into_iter().enumerate() {
            assert_eq!(role.name(), ROLES[index].name);
            assert_eq!(role.title(), ROLES[index].title);
        }
    }

    #[test]
    fn role_name_matches_builtin_and_none_for_anonymous() {
        assert_eq!(Role::Anonymous.role_name(), None);
        for role in ALL_ROLES
            .into_iter()
            .filter(|&role| role != Role::Anonymous)
        {
            assert_eq!(
                role.role_name().as_ref().map(RoleName::as_str),
                Some(role.name()),
                "{role:?}"
            );
        }
    }

    /// Token roles are no longer a check constraint (tokens live in
    /// `robot_memberships.role_names`, checked only for shape). A role name
    /// resolves against `public.roles`, so every name a token may hold must
    /// be a built-in role that the schema seeds for each project.
    #[test]
    fn token_roles_are_seeded_builtin_roles() {
        let schema = include_str!("../../../liberty-store/schema/current.sql");
        let seeded = seeded_builtin_role_names(schema);
        assert!(
            !seeded.is_empty(),
            "schema/current.sql seeds no built-in roles"
        );
        for role in ALL_ROLES
            .into_iter()
            .filter(|&role| role != Role::Anonymous)
        {
            assert!(
                seeded.contains(&role.name()),
                "token role `{}` is not a built-in role seeded by schema/current.sql ({seeded:?})",
                role.name()
            );
        }
    }

    /// The `role_name` of each `VALUES` row of `seed_project_builtin_roles`:
    /// the line after `target_project,`.
    fn seeded_builtin_role_names(schema: &str) -> Vec<&str> {
        let body = schema
            .split("seed_project_builtin_roles(target_project text)")
            .nth(1)
            .expect("schema/current.sql defines seed_project_builtin_roles");
        let mut lines = body.lines().map(str::trim);
        let mut names = Vec::new();
        while let Some(line) = lines.next() {
            if line == "target_project," {
                let name = lines
                    .next()
                    .expect("a role_name line follows target_project");
                names.push(name.trim_end_matches(',').trim_matches('\''));
            }
        }
        names
    }

    #[test]
    fn project_infrastructure_includes_workspace_manifests() {
        for role in ALL_ROLES {
            assert_eq!(
                role.may_in_project(ProjectPermission::InspectTelemetry),
                role == Role::Administrator
            );
            for perm in [
                ProjectPermission::ManageDatasets,
                ProjectPermission::ManageGraphql,
                ProjectPermission::ManageSchemas,
            ] {
                assert_eq!(
                    role.may_in_project(perm),
                    matches!(role, Role::Administrator | Role::Developer),
                    "{} ({})",
                    role.name(),
                    perm.as_str()
                );
            }
        }
    }

    /// The wire names and titles of `roles[]`, as Sanity spells them.
    #[test]
    fn roles_have_their_wire_names_and_titles() {
        let shown: Vec<_> = [
            Role::Anonymous,
            Role::Viewer,
            Role::Editor,
            Role::Developer,
            Role::Administrator,
        ]
        .map(|role| (role.name(), role.title()))
        .into();
        assert_eq!(
            shown,
            [
                ("anonymous", "Anonymous"),
                ("viewer", "Viewer"),
                ("editor", "Editor"),
                ("developer", "Developer"),
                ("administrator", "Administrator"),
            ]
        );
    }

    #[test]
    fn token_roles_parse_and_anonymous_does_not() {
        for role in [Role::Viewer, Role::Editor, Role::Administrator] {
            assert_eq!(role.name().parse(), Ok(role));
        }
        for name in ["anonymous", "developer", "Editor", "owner", ""] {
            assert_eq!(name.parse::<Role>(), Err(UnknownRole(name.to_owned())));
        }
    }
}
