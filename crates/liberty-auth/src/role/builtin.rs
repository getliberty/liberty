//! [`BuiltinRole`]: the five project roles every project holds
//! (`schema/current.sql` seeds them), and the one home of their wire names,
//! titles, permission tiers and precedence. The document grants of each
//! (`grants/builtin.rs`) and its management grants
//! (`liberty-manage` `ProjectRole`) are keyed by this type, never by a
//! name of their own. Human review: auth.

use std::str::FromStr;

use super::Role;
use crate::grants::RoleName;

/// A built-in project role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinRole {
    /// Full control of the project.
    Administrator,
    /// Infrastructure: datasets, GraphQL, workspace schemas.
    Developer,
    /// Edits content.
    Editor,
    /// Drafts content.
    Contributor,
    /// Reads.
    Viewer,
}

/// One row of [`ROWS`].
struct Row {
    role: BuiltinRole,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    tier: Role,
    precedence: u8,
    applies_to_robots: bool,
}

/// Each built-in role: its wire name (`roles[].name`), title, description,
/// permission tier, precedence among a holder's roles (`administrator(5) >
/// developer(4) > editor(3) > contributor(2) > viewer(1)`; a custom role is
/// 0) and whether robot tokens may hold it (`appliesToRobots`). A
/// contributor's tier is `Viewer`: its writes come from its document grants
/// only.
const ROWS: [Row; 5] = [
    Row {
        role: BuiltinRole::Administrator,
        name: "administrator",
        title: "Administrator",
        description: "Read and write access to all datasets, with full access to all project settings.",
        tier: Role::Administrator,
        precedence: 5,
        applies_to_robots: true,
    },
    Row {
        role: BuiltinRole::Developer,
        name: "developer",
        title: "Developer",
        description: "Read and write access to all datasets, with access to project settings for developers.",
        tier: Role::Developer,
        precedence: 4,
        applies_to_robots: false,
    },
    Row {
        role: BuiltinRole::Editor,
        name: "editor",
        title: "Editor",
        description: "Read and write access to all datasets, with limited access to project settings.",
        tier: Role::Editor,
        precedence: 3,
        applies_to_robots: true,
    },
    Row {
        role: BuiltinRole::Contributor,
        name: "contributor",
        title: "Contributor",
        description: "Read and write access to draft content within all datasets, with no access to project settings.",
        tier: Role::Viewer,
        precedence: 2,
        applies_to_robots: false,
    },
    Row {
        role: BuiltinRole::Viewer,
        name: "viewer",
        title: "Viewer",
        description: "Read-only access to all datasets, with no access to project settings.",
        tier: Role::Viewer,
        precedence: 1,
        applies_to_robots: true,
    },
];

impl BuiltinRole {
    /// Every built-in role, in table order (most privileged first).
    pub const ALL: [Self; 5] = [
        Self::Administrator,
        Self::Developer,
        Self::Editor,
        Self::Contributor,
        Self::Viewer,
    ];

    const fn row(self) -> &'static Row {
        &ROWS[self as usize]
    }

    /// The wire name (`roles[].name`, a membership's `role_name`).
    pub const fn name(self) -> &'static str {
        self.row().name
    }

    /// The wire title (`roles[].title`).
    pub const fn title(self) -> &'static str {
        self.row().title
    }

    /// The wire description (`roles[].description`, matching `schema/current.sql`).
    pub const fn description(self) -> &'static str {
        self.row().description
    }

    /// The permission tier a holder of this role gets.
    pub const fn tier(self) -> Role {
        self.row().tier
    }

    /// Whether a robot API token may be issued with this role (`appliesToRobots`).
    pub const fn applies_to_robots(self) -> bool {
        self.row().applies_to_robots
    }

    /// Its validated [`RoleName`].
    pub fn role_name(self) -> RoleName {
        RoleName::from_builtin_static(self.name())
    }

    /// Its rank among a holder's roles (higher wins; a custom role is 0).
    pub(crate) const fn precedence(self) -> u8 {
        self.row().precedence
    }

    /// The built-in role named `name`, if any (exact, case-sensitive).
    pub fn named(name: &str) -> Option<Self> {
        ROWS.iter().find(|row| row.name == name).map(|row| row.role)
    }
}

/// A name that is not a built-in role.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is not a built-in role: use administrator, developer, editor, contributor or viewer"
)]
pub struct NotBuiltinRole(pub String);

impl FromStr for BuiltinRole {
    type Err = NotBuiltinRole;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::named(name).ok_or_else(|| NotBuiltinRole(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{BuiltinRole, ROWS};

    #[test]
    fn the_table_is_in_variant_order() {
        for (index, row) in ROWS.iter().enumerate() {
            assert_eq!(row.role as usize, index, "{}", row.name);
            assert_eq!(BuiltinRole::ALL[index], row.role);
        }
    }

    #[test]
    fn names_round_trip_and_nothing_else_parses() {
        for role in BuiltinRole::ALL {
            assert_eq!(role.name().parse(), Ok(role));
            assert_eq!(role.role_name().as_str(), role.name());
        }
        for name in ["anonymous", "Editor", "owner", ""] {
            assert!(name.parse::<BuiltinRole>().is_err(), "{name}");
        }
    }

    #[test]
    fn robot_issuability_matches_token_role_parser() {
        let flags: Vec<_> = BuiltinRole::ALL
            .into_iter()
            .map(|role| (role, role.applies_to_robots()))
            .collect();
        assert_eq!(
            flags,
            [
                (BuiltinRole::Administrator, true),
                (BuiltinRole::Developer, false),
                (BuiltinRole::Editor, true),
                (BuiltinRole::Contributor, false),
                (BuiltinRole::Viewer, true),
            ]
        );
        for role in BuiltinRole::ALL {
            assert_eq!(
                role.name().parse::<super::Role>().is_ok(),
                role.applies_to_robots(),
                "{role:?}"
            );
        }
    }

    /// Single source of truth: `schema/current.sql` seeds the exact five
    /// built-in `(name, title, description)` tuples in [`BuiltinRole::ALL`]
    /// order.
    #[test]
    fn builtin_metadata_matches_the_schema_seed_verbatim() {
        fn unquote(s: &str) -> &str {
            s.trim_end_matches(',').trim_matches('\'')
        }
        let schema = include_str!("../../../liberty-store/schema/current.sql");
        let body = schema
            .split("seed_project_builtin_roles(target_project text)")
            .nth(1)
            .expect("schema/current.sql defines seed_project_builtin_roles");
        let mut lines = body.lines().map(str::trim);
        let mut seeded = Vec::new();
        while let Some(line) = lines.next() {
            if line == "target_project," {
                let name = unquote(lines.next().expect("role_name line"));
                let title = unquote(lines.next().expect("title line"));
                let description = unquote(lines.next().expect("description line"));
                seeded.push((name, title, description));
            }
        }
        let expected: Vec<_> = BuiltinRole::ALL
            .into_iter()
            .map(|role| (role.name(), role.title(), role.description()))
            .collect();
        assert_eq!(seeded, expected);
    }
}
