//! What an identity may do: read and history visibility from its dataset's
//! ACL mode and compiled role grants ([`read_access`], [`history_access`]),
//! whether it is a member of a project at all ([`authorize_member`]), and
//! permissions from its role: on documents ([`authorize`]) and on the project
//! itself ([`authorize_project`]).
//!
//! **One rule for strangers** (decision `2026-12-18-session-admission-fix`):
//! a signed-in caller holding no role in the project (a session of a user
//! who is no member, owner decisions F6) is a stranger. Every read serves it
//! exactly as an anonymous caller ([`anonymous_access`]; the API hands its
//! data-plane handlers [`Identity::in_project`]); a refusal tells it from
//! anonymous ([`AccessDenied::NoRole`]: 403, not 401). Human review: auth.

use liberty_core::{AclMode, DatasetScope, ProjectId};
use liberty_store::{ReadAccess, ReadGrant, WriteGrants};

use crate::grants::{CompiledGrants, GrantError, Permission};
use crate::identity::Identity;
use crate::role::{BuiltinRole, ProjectPermission};

/// What `identity` may read in `scope` (a dataset with `acl`), given its
/// resolved [`CompiledGrants`] (when authenticated).
///
/// - Anonymous callers, and strangers holding no role, read
///   [`anonymous_access`].
/// - Built-in `administrator` shortcuts to [`ReadAccess::All`] when exact
///   (zero grant overhead on the admin fast path).
/// - Any other authenticated caller with `Some(grants)` receives
///   [`ReadAccess::Granted`] built from `grants.read_grant(identity, scope)`
///   (or [`ReadAccess::All`] if the grant normalizes to allow-all).
/// - Authenticated callers with `None` grants fall back to the cached built-in
///   roles assigned to the identity, and **fail
///   closed** (`ReadGrant::deny_all()`) for unresolved custom roles.
pub fn read_access(
    identity: &Identity,
    scope: &DatasetScope,
    acl: AclMode,
    grants: Option<&CompiledGrants>,
) -> Result<ReadAccess, GrantError> {
    grant_read_access(identity, grants, anonymous_access(acl), |compiled| {
        compiled.read_grant(identity, scope)
    })
}

/// What `identity` may read in history endpoints (`/data/history/*`) for
/// `scope`, built strictly from compiled grants conferring
/// [`Permission::History`]. Anonymous callers and strangers always receive
/// [`ReadAccess::Nothing`] regardless of dataset ACL mode. Human review: auth.
pub fn history_access(
    identity: &Identity,
    scope: &DatasetScope,
    grants: Option<&CompiledGrants>,
) -> Result<ReadAccess, GrantError> {
    grant_read_access(identity, grants, ReadAccess::Nothing, |compiled| {
        compiled.history_grant(identity, scope)
    })
}

fn grant_read_access(
    identity: &Identity,
    grants: Option<&CompiledGrants>,
    when_no_role: ReadAccess,
    build: impl FnOnce(&CompiledGrants) -> Result<ReadGrant, GrantError>,
) -> Result<ReadAccess, GrantError> {
    match resolve_role_grants(identity, grants)? {
        RoleGrants::NoRole => Ok(when_no_role),
        RoleGrants::Administrator => Ok(ReadAccess::All),
        RoleGrants::UnresolvedCustom => Ok(ReadAccess::Granted(ReadGrant::deny_all())),
        RoleGrants::Compiled(compiled) => {
            let grant = build(&compiled)?;
            if grant.is_allow_all() {
                Ok(ReadAccess::All)
            } else {
                Ok(ReadAccess::Granted(grant))
            }
        }
    }
}

/// What `identity` may write in `scope`, built strictly from compiled role
/// grants conferring [`Permission::Create`], [`Permission::Update`], and
/// [`Permission::EditHistory`] (M5 Task G2b; human review: auth).
///
/// - Anonymous callers and strangers always receive [`WriteGrants::deny_all`].
/// - Built-in `administrator` shortcuts to [`WriteGrants::allow_all`] when no
///   non-administrator compiled override is supplied.
/// - Authenticated callers with `None` grants fall back to cached built-in
///   roles assigned to the identity, and **fail closed**
///   ([`WriteGrants::deny_all`]) for unresolved custom roles.
pub fn write_grants(
    identity: &Identity,
    scope: &DatasetScope,
    grants: Option<&CompiledGrants>,
) -> Result<WriteGrants, GrantError> {
    match resolve_role_grants(identity, grants)? {
        RoleGrants::NoRole | RoleGrants::UnresolvedCustom => Ok(WriteGrants::deny_all()),
        RoleGrants::Administrator => Ok(WriteGrants::allow_all()),
        RoleGrants::Compiled(compiled) => compiled.write_grants(identity, scope),
    }
}

enum RoleGrants {
    NoRole,
    Administrator,
    UnresolvedCustom,
    Compiled(CompiledGrants),
}

fn resolve_role_grants(
    identity: &Identity,
    grants: Option<&CompiledGrants>,
) -> Result<RoleGrants, GrantError> {
    if !identity.holds_role() {
        return Ok(RoleGrants::NoRole);
    }
    if identity.is_administrator()
        && grants.is_none_or(|compiled| {
            compiled.role_name().as_str() == BuiltinRole::Administrator.name()
        })
    {
        return Ok(RoleGrants::Administrator);
    }
    match grants {
        Some(compiled) => Ok(RoleGrants::Compiled(compiled.clone())),
        None => match identity.builtin_grants()? {
            Some(compiled) => Ok(RoleGrants::Compiled(compiled)),
            None => Ok(RoleGrants::UnresolvedCustom),
        },
    }
}

/// What an anonymous caller, or a stranger holding no role in the project,
/// reads in a dataset with `acl`: the root-path documents of a public
/// dataset and nothing of a private or custom one (empty results, not 401,
/// OQ-R5). The one mapping of both.
pub const fn anonymous_access(acl: AclMode) -> ReadAccess {
    match acl {
        AclMode::Public => ReadAccess::PublicRootIds,
        AclMode::Private | AclMode::Custom => ReadAccess::Nothing,
    }
}

/// Why a check refused: the API answers 401 to an anonymous caller and 403
/// to a signed-in one without access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccessDenied {
    /// No credentials: sign in first.
    #[error("no credentials")]
    Anonymous,
    /// Signed in, but holding no role in the project: a stranger to it.
    #[error("a role in this project is required")]
    NoRole,
    /// Signed in, but the role lacks this permission.
    #[error("permission \"{}\" required", .0.as_str())]
    Missing(Permission),
    /// Signed in, but the role may not do this to the project.
    #[error("project permission \"{}\" required", .0.as_str())]
    MissingInProject(ProjectPermission),
}

/// Whether `identity` holds every permission in `needed` (in every
/// document; per-document grant filters are M5). The first one missing is
/// reported.
pub fn authorize(identity: &Identity, needed: &[Permission]) -> Result<(), AccessDenied> {
    match needed
        .iter()
        .find(|&&permission| !identity.role.may(permission))
    {
        None => Ok(()),
        Some(_) if !identity.is_authenticated() => Err(AccessDenied::Anonymous),
        Some(&missing) => Err(AccessDenied::Missing(missing)),
    }
}

/// Whether `identity` is a member of `project`, the project its
/// credentials were checked for (`None`: none was, on the global host,
/// where a session is user-wide and any signed-in caller passes). The one
/// membership rule of every endpoint that needs one.
pub fn authorize_member(
    identity: &Identity,
    project: Option<&ProjectId>,
) -> Result<(), AccessDenied> {
    if !identity.is_authenticated() {
        Err(AccessDenied::Anonymous)
    } else if project.is_some() && !identity.holds_role() {
        Err(AccessDenied::NoRole)
    } else {
        Ok(())
    }
}

/// Whether `identity` may do `needed` to its project (create datasets,
/// change their settings) through its exact built-in role.
pub fn authorize_project(
    identity: &Identity,
    needed: ProjectPermission,
) -> Result<(), AccessDenied> {
    if identity.has_exact_role() && identity.role.may_in_project(needed) {
        Ok(())
    } else if identity.is_authenticated() {
        Err(AccessDenied::MissingInProject(needed))
    } else {
        Err(AccessDenied::Anonymous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grants::{GrantSpec, PermissionSet, RoleDefinition, RoleName};
    use crate::identity::User;
    use crate::role::Role;

    fn user() -> Identity {
        Identity {
            user: Some(User::dev("u1", "U", "u@example.test", "liberty-dev")),
            role: Role::Administrator,
            role_names: [].into(),
        }
    }

    fn scope() -> DatasetScope {
        DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        }
    }

    #[test]
    fn anonymous_reads_root_ids_of_public_datasets_only() {
        let anonymous = Identity::anonymous();
        let ds = scope();
        assert_eq!(
            read_access(&anonymous, &ds, AclMode::Public, None).unwrap(),
            ReadAccess::PublicRootIds
        );
        assert_eq!(
            read_access(&anonymous, &ds, AclMode::Private, None).unwrap(),
            ReadAccess::Nothing
        );
        assert_eq!(
            read_access(&anonymous, &ds, AclMode::Custom, None).unwrap(),
            ReadAccess::Nothing
        );
        for acl in [AclMode::Public, AclMode::Private, AclMode::Custom] {
            assert_eq!(
                read_access(&user(), &ds, acl, None).unwrap(),
                ReadAccess::All
            );
        }
    }

    /// A signed-in caller with no role where it was resolved (owner
    /// decisions F6).
    fn stranger() -> Identity {
        Identity {
            role: Role::Anonymous,
            ..user()
        }
    }

    #[test]
    fn a_stranger_reads_and_writes_exactly_as_anonymous() {
        let anonymous = Identity::anonymous();
        let ds = scope();
        for acl in [AclMode::Public, AclMode::Private, AclMode::Custom] {
            assert_eq!(
                read_access(&stranger(), &ds, acl, None).unwrap(),
                read_access(&anonymous, &ds, acl, None).unwrap(),
                "{acl:?}"
            );
            assert_eq!(
                history_access(&stranger(), &ds, None).unwrap(),
                ReadAccess::Nothing
            );
            assert_eq!(
                history_access(&anonymous, &ds, None).unwrap(),
                ReadAccess::Nothing
            );
        }
        assert!(write_grants(&stranger(), &ds, None).unwrap().is_deny_all());
        let p1: ProjectId = "p1".parse().unwrap();
        assert_eq!(stranger().in_project(Some(&p1)), anonymous);
        assert_eq!(stranger().in_project(None), stranger(), "user-wide");
        assert_eq!(user().in_project(Some(&p1)), user());
    }

    /// One membership rule: 401 for no credentials, 403 for no role in the
    /// project, any signed-in caller where no project was resolved.
    #[test]
    fn membership_tells_a_stranger_from_anonymous() {
        let p1: ProjectId = "p1".parse().unwrap();
        let anonymous = Identity::anonymous();
        assert_eq!(
            authorize_member(&anonymous, Some(&p1)),
            Err(AccessDenied::Anonymous)
        );
        assert_eq!(
            authorize_member(&anonymous, None),
            Err(AccessDenied::Anonymous)
        );
        assert_eq!(
            authorize_member(&stranger(), Some(&p1)),
            Err(AccessDenied::NoRole)
        );
        assert_eq!(authorize_member(&stranger(), None), Ok(()));
        assert_eq!(authorize_member(&user(), Some(&p1)), Ok(()));
        assert_eq!(
            AccessDenied::NoRole.to_string(),
            "a role in this project is required"
        );
    }

    #[test]
    fn custom_role_builds_read_grant_and_fails_closed_without_compiled_grants() {
        let custom_id = Identity {
            role: Role::Viewer,
            role_names: [RoleName::new("posts-only").unwrap()].into(),
            ..user()
        };
        let ds = scope();
        // Without compiled grants, a custom role fails closed (never defaults to All).
        assert_eq!(
            read_access(&custom_id, &ds, AclMode::Private, None).unwrap(),
            ReadAccess::Granted(ReadGrant::deny_all())
        );

        let def = RoleDefinition {
            name: RoleName::new("posts-only").unwrap(),
            title: "Posts Only".into(),
            grants: vec![GrantSpec {
                filter: r#"_type == "post""#.into(),
                permissions: PermissionSet::from_slice(&[Permission::Read]),
            }],
        };
        let compiled = CompiledGrants::compile(&def).unwrap();
        let access = read_access(&custom_id, &ds, AclMode::Private, Some(&compiled)).unwrap();
        assert!(
            matches!(access, ReadAccess::Granted(ref g) if !g.is_allow_all() && !g.is_deny_all())
        );
    }

    /// Missing credentials and missing permissions remain distinct.
    #[test]
    fn dataset_management_requires_an_exact_infrastructure_role() {
        let manage = ProjectPermission::ManageDatasets;
        assert_eq!(authorize_project(&user(), manage), Ok(()));
        let developer = Identity {
            role: Role::Developer,
            ..user()
        };
        assert!(!developer.is_administrator());
        assert_eq!(authorize_project(&developer, manage), Ok(()));
        for role in [Role::Developer, Role::Administrator] {
            let custom = Identity {
                role,
                role_names: [RoleName::new("custom").unwrap()].into(),
                ..user()
            };
            assert_eq!(
                authorize_project(&custom, manage),
                Err(AccessDenied::MissingInProject(manage))
            );
        }
        for role in [Role::Editor, Role::Viewer] {
            let signed_in = Identity { role, ..user() };
            let denied = authorize_project(&signed_in, manage);
            assert_eq!(denied, Err(AccessDenied::MissingInProject(manage)));
            assert_eq!(
                denied.unwrap_err().to_string(),
                "project permission \"manage datasets\" required"
            );
        }
        assert_eq!(
            authorize_project(&Identity::anonymous(), manage),
            Err(AccessDenied::Anonymous)
        );
    }
}
