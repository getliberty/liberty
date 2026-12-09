//! Built-in project roles (`schema/current.sql` and M5 plan G1 translation
//! table). Human review: grants — every row below translates a public Sanity
//! sentence into GROQ grants and requires owner approval.
//!
//! 1. `administrator`: `_id in path("**")` → read, create, update, history, editHistory
//! 2. `editor`: `_id in path("**")` → read, create, update, history
//! 3. `developer`: `_id in path("**")` → read, create, update, history
//! 4. `contributor`: `_id in path("**")` → read, history;
//!    `_id in path("drafts.**") || _id in path("versions.**")` → create, update;
//!    image and file assets → create (decision `2026-12-16-contributor-asset-grants`)
//! 5. `viewer`: `_id in path("**")` → read, history
//! 6. `viewer` on a `comments` addon dataset:
//!    `_type == "comment"` → create, update (layered on top of inherited grants)

use std::sync::OnceLock;

use liberty_store::AddonProfile;

use super::{CompiledGrants, GrantError, GrantSpec, Permission, PermissionSet, RoleDefinition};
use crate::role::{BuiltinRole, Role};

use Permission::{Create, History, Read, Update};

/// Every document, drafts and versions included (`**` crosses dots).
const ALL_DOCUMENTS_FILTER: &str = r#"_id in path("**")"#;

/// Drafts and release versions (excludes published root ids).
const DRAFTS_AND_VERSIONS_FILTER: &str =
    r#"_id in path("drafts.**") || _id in path("versions.**")"#;

/// Comment documents on a `comments` addon dataset.
const COMMENT_DOCUMENTS_FILTER: &str = r#"_type == "comment""#;

struct BuiltinGrantRow {
    filter: &'static str,
    permissions: &'static [Permission],
}

struct BuiltinRoleRow {
    role: BuiltinRole,
    grants: &'static [BuiltinGrantRow],
}

/// The 5 built-in roles seeded for every project by `schema/current.sql`
/// (human review: grants, M5 plan G1 translation table rows 1–5).
const BUILTIN_TABLE: &[BuiltinRoleRow] = &[
    BuiltinRoleRow {
        role: BuiltinRole::Administrator,
        grants: &[BuiltinGrantRow {
            filter: ALL_DOCUMENTS_FILTER,
            permissions: BuiltinRole::Administrator.tier().permissions(),
        }],
    },
    BuiltinRoleRow {
        role: BuiltinRole::Developer,
        grants: &[BuiltinGrantRow {
            filter: ALL_DOCUMENTS_FILTER,
            permissions: BuiltinRole::Developer.tier().permissions(),
        }],
    },
    BuiltinRoleRow {
        role: BuiltinRole::Editor,
        grants: &[BuiltinGrantRow {
            filter: ALL_DOCUMENTS_FILTER,
            permissions: BuiltinRole::Editor.tier().permissions(),
        }],
    },
    BuiltinRoleRow {
        role: BuiltinRole::Contributor,
        grants: &[
            BuiltinGrantRow {
                filter: ALL_DOCUMENTS_FILTER,
                permissions: &[Read, History],
            },
            BuiltinGrantRow {
                filter: DRAFTS_AND_VERSIONS_FILTER,
                permissions: &[Create, Update],
            },
            BuiltinGrantRow {
                filter: r#"_type == "sanity.imageAsset""#,
                permissions: &[Create],
            },
            BuiltinGrantRow {
                filter: r#"_type == "sanity.fileAsset""#,
                permissions: &[Create],
            },
        ],
    },
    BuiltinRoleRow {
        role: BuiltinRole::Viewer,
        grants: &[BuiltinGrantRow {
            filter: ALL_DOCUMENTS_FILTER,
            permissions: BuiltinRole::Viewer.tier().permissions(),
        }],
    },
];

impl BuiltinRole {
    /// Whether the role reads every document of its project's datasets
    /// (`Read` on every document, drafts and versions included). Const, so
    /// a table keyed by the role is checked against it when it compiles
    /// (`liberty-manage`: who may see webhooks). O(grants).
    pub const fn reads_every_document(self) -> bool {
        let mut row = 0;
        while row < BUILTIN_TABLE.len() {
            let grants = BUILTIN_TABLE[row].grants;
            let mut grant = 0;
            while BUILTIN_TABLE[row].role as u8 == self as u8 && grant < grants.len() {
                let reads = grants[grant].permissions;
                if same_text(grants[grant].filter, ALL_DOCUMENTS_FILTER) && holds_read(reads) {
                    return true;
                }
                grant += 1;
            }
            row += 1;
        }
        false
    }
}

/// Whether `a` and `b` are the same text, in a const context. O(length).
const fn same_text(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut at = 0;
    while a.len() == b.len() && at < a.len() && a[at] == b[at] {
        at += 1;
    }
    a.len() == b.len() && at == a.len()
}

/// Whether `permissions` hold [`Read`], in a const context.
const fn holds_read(permissions: &[Permission]) -> bool {
    let mut at = 0;
    while at < permissions.len() {
        if matches!(permissions[at], Read) {
            return true;
        }
        at += 1;
    }
    false
}

/// Names of the built-in project roles, in definition order. Materialize
/// the slice at compile time so membership checks need no allocation.
pub fn builtin_role_names() -> &'static [&'static str] {
    const NAMES: [&str; BuiltinRole::ALL.len()] = {
        let mut names = [""; BuiltinRole::ALL.len()];
        let mut index = 0;
        while index < names.len() {
            names[index] = BuiltinRole::ALL[index].name();
            index += 1;
        }
        names
    };
    &NAMES
}

/// Built-in project role names and titles in definition order. Borrowing
/// just the labels avoids materializing grants for management discovery.
pub fn builtin_role_labels() -> impl ExactSizeIterator<Item = (&'static str, &'static str)> {
    BuiltinRole::ALL
        .into_iter()
        .map(|role| (role.name(), role.title()))
}

/// Returns the [`RoleDefinition`] for a built-in role name, or
/// [`GrantError::UnknownBuiltinRole`] if `name` is not one of the 5 built-in
/// roles.
pub fn builtin_definition(name: &str) -> Result<RoleDefinition, GrantError> {
    let Some(role) = BuiltinRole::named(name) else {
        return Err(GrantError::UnknownBuiltinRole(name.to_owned()));
    };
    let row = &BUILTIN_TABLE[role as usize];
    Ok(RoleDefinition {
        name: role.role_name(),
        title: role.title().to_owned(),
        grants: to_specs(row.grants),
    })
}

/// Returns the cached [`CompiledGrants`] for a built-in role name, compiled
/// once per process (zero per-request GROQ parse/probe cost for built-in roles).
pub fn builtin_compiled(name: &str) -> Result<CompiledGrants, GrantError> {
    compiled_for(name, None)
}

pub(super) fn compiled_for(
    name: &str,
    addon: Option<AddonProfile>,
) -> Result<CompiledGrants, GrantError> {
    type Cache = [OnceLock<Result<CompiledGrants, GrantError>>; BUILTIN_TABLE.len()];
    static PARENT: Cache = [const { OnceLock::new() }; BUILTIN_TABLE.len()];
    static COMMENTS: Cache = [const { OnceLock::new() }; BUILTIN_TABLE.len()];
    let cache = match addon {
        None => &PARENT,
        Some(AddonProfile::Comments) => &COMMENTS,
    };
    let Some(role) = BuiltinRole::named(name) else {
        return Err(GrantError::UnknownBuiltinRole(name.to_owned()));
    };
    cache[role as usize]
        .get_or_init(|| {
            let mut def = builtin_definition(role.name())?;
            if let Some(profile) = addon {
                def = def.with_addon(profile);
            }
            CompiledGrants::compile(&def)
        })
        .clone()
}

struct AddonGrant {
    role: BuiltinRole,
    profile: AddonProfile,
    grants: &'static [BuiltinGrantRow],
}

const ADDON_GRANTS: &[AddonGrant] = &[AddonGrant {
    role: BuiltinRole::Viewer,
    profile: AddonProfile::Comments,
    grants: &[BuiltinGrantRow {
        filter: COMMENT_DOCUMENTS_FILTER,
        permissions: &[Create, Update],
    }],
}];

fn addons_for(role: BuiltinRole) -> impl Iterator<Item = &'static AddonGrant> {
    ADDON_GRANTS.iter().filter(move |row| row.role == role)
}

pub(super) fn varies_by_profile(role: &str) -> bool {
    BuiltinRole::named(role).is_some_and(|builtin| addons_for(builtin).next().is_some())
}

/// Returns extra [`GrantSpec`]s layered onto `role_name`'s inherited parent
/// grants when operating on an addon dataset of `profile` (M5 plan G1 row 6;
/// human review: grants).
pub fn addon_grants_for_role(role_name: &str, profile: AddonProfile) -> Vec<GrantSpec> {
    BuiltinRole::named(role_name)
        .and_then(|role| addons_for(role).find(|row| row.profile == profile))
        .map_or_else(Vec::new, |row| to_specs(row.grants))
}

/// Built-in grant specs for a legacy/token [`Role`] (empty for anonymous).
pub(super) fn builtin_grants_for_role(role: Role) -> Vec<GrantSpec> {
    role.builtin().map_or_else(Vec::new, |builtin| {
        to_specs(BUILTIN_TABLE[builtin as usize].grants)
    })
}

fn to_specs(rows: &[BuiltinGrantRow]) -> Vec<GrantSpec> {
    rows.iter()
        .map(|row| GrantSpec {
            filter: row.filter.to_owned(),
            permissions: PermissionSet::from_slice(row.permissions),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use liberty_store::{AddonProfile, encode_stored_grants};

    use super::*;

    #[test]
    fn builtin_names_match_table_order_and_reject_unknown() {
        let table: Vec<_> = BUILTIN_TABLE.iter().map(|row| row.role).collect();
        assert_eq!(table, BuiltinRole::ALL);
        let table_names: Vec<_> = table.iter().map(|role| role.name()).collect();
        assert_eq!(builtin_role_names(), table_names.as_slice());
        assert_eq!(
            builtin_definition("custom"),
            Err(GrantError::UnknownBuiltinRole("custom".to_owned()))
        );
    }

    /// Single source of truth check: every built-in role's serialized grants
    /// JSON matches the exact JSON literal the schema seeds.
    #[test]
    fn builtin_definitions_match_the_schema_seed_verbatim() {
        let schema = include_str!("../../../liberty-store/schema/current.sql");
        for &name in builtin_role_names() {
            let def = builtin_definition(name).unwrap();
            let encoded = encode_stored_grants(&def.to_stored_grants()).unwrap();
            let sql_literal = format!("'{encoded}'");
            assert!(
                schema.contains(&sql_literal),
                "schema/current.sql does not contain exact grants JSON for {name}: {sql_literal}"
            );
        }
    }

    #[test]
    fn varies_by_profile_matches_addon_table() {
        assert!(varies_by_profile("viewer"));
        for role in [
            "administrator",
            "developer",
            "editor",
            "contributor",
            "custom-role",
        ] {
            assert!(!varies_by_profile(role), "{role}");
        }
    }

    #[test]
    fn viewer_gets_comment_create_and_update_on_comments_addon() {
        let extra = addon_grants_for_role("viewer", AddonProfile::Comments);
        assert_eq!(
            extra,
            vec![GrantSpec {
                filter: r#"_type == "comment""#.to_owned(),
                permissions: PermissionSet::from_slice(&[Create, Update]),
            }]
        );
        assert_eq!(
            addon_grants_for_role("editor", AddonProfile::Comments),
            Vec::new()
        );
    }

    /// Every built-in role reads every document (each row's first grant);
    /// the check matches the filter's text exactly.
    #[test]
    fn every_builtin_role_reads_every_document() {
        for role in BuiltinRole::ALL {
            assert!(role.reads_every_document(), "{role:?}");
        }
        assert!(same_text(ALL_DOCUMENTS_FILTER, r#"_id in path("**")"#));
        assert!(!same_text(ALL_DOCUMENTS_FILTER, DRAFTS_AND_VERSIONS_FILTER));
        assert!(!same_text("_id", "_id in"));
        assert!(!holds_read(&[Create, Update]));
    }

    /// Guards `ResolvedReadAccess::resolve`'s `addon = None` fast path:
    /// addon profiles may layer extra write permissions (e.g. viewer comments),
    /// never extra `Read` or `History` permissions beyond inherited parent grants.
    #[test]
    fn no_addon_profile_grants_read_or_history() {
        for profile in [AddonProfile::Comments] {
            for &role in builtin_role_names() {
                for spec in addon_grants_for_role(role, profile) {
                    assert!(
                        !spec.permissions.contains(Read) && !spec.permissions.contains(History),
                        "addon {profile:?} for {role} unexpectedly granted read/history: {spec:?}"
                    );
                }
            }
        }
    }
}
