//! Store-backed adapters for [`CredentialSource`] and [`MembershipSource`]
//! (`liberty-store`'s `public.sessions`, `public.robots`, `public.memberships`,
//! `public.organization_memberships`, `public.robot_memberships`, and
//! `public.instance_admins`). Human review: auth.

use futures_util::future::BoxFuture;
use liberty_auth::BuiltinRole;
use liberty_core::Timestamp;
use liberty_store::{AccessCatalog, ResolvedPrincipalMemberships, Store, StoreError};

use crate::policy::{
    Memberships, OrganizationMembership, OrganizationRole, ProjectMembership, ProjectRole,
};
use crate::principal::credential::Presented;
use crate::principal::identity::Principal;
use crate::principal::resolve::CredentialSource;
use crate::service::{ManageTx, MembershipSource};

/// Production [`CredentialSource`] backed by [`Store`] (one round trip over
/// `public.sessions` + `public.users` and `public.robots`).
#[derive(Debug, Clone)]
pub struct StoreCredentialSource {
    store: Store,
}

impl StoreCredentialSource {
    /// Adapts `store` as a [`CredentialSource`].
    pub const fn new(store: Store) -> Self {
        Self { store }
    }
}

impl CredentialSource for StoreCredentialSource {
    fn authenticate_digest<'a>(
        &'a self,
        sha256: &'a [u8; 32],
        now: Timestamp,
    ) -> BoxFuture<'a, std::result::Result<Option<Presented>, StoreError>> {
        Box::pin(async move {
            let found = self
                .store
                .access()
                .find_principal_by_token_digest(sha256, now)
                .await?;
            Ok(found.map(|presented| Presented {
                principal: presented.principal,
                bound_project: presented.bound_project,
                console_login: None,
            }))
        })
    }
}

/// Production [`MembershipSource`] backed by [`Store`] (one round trip via
/// `AccessCatalog::resolve_user_memberships` / `resolve_robot_memberships`).
#[derive(Debug, Clone)]
pub struct StoreMembershipSource {
    store: Store,
}

impl StoreMembershipSource {
    /// Adapts `store` as a [`MembershipSource`].
    pub const fn new(store: Store) -> Self {
        Self { store }
    }
}

impl MembershipSource for StoreMembershipSource {
    fn memberships<'a>(
        &'a self,
        principal: &'a Principal,
    ) -> BoxFuture<'a, crate::error::Result<Memberships>> {
        Box::pin(async move {
            let resolved = match principal {
                Principal::User(user) => self.store.access().resolve_user_memberships(user).await?,
                Principal::Robot(robot) => {
                    self.store.access().resolve_robot_memberships(robot).await?
                }
            };
            convert_memberships(resolved)?.effective_for(principal)
        })
    }

    fn memberships_on<'a>(
        &'a self,
        principal: &'a Principal,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, crate::error::Result<Memberships>> {
        Box::pin(async move {
            let resolved = match principal {
                Principal::User(user) => {
                    AccessCatalog::resolve_user_memberships_in(tx.conn(), user).await?
                }
                Principal::Robot(robot) => {
                    AccessCatalog::resolve_robot_memberships_in(tx.conn(), robot).await?
                }
            };
            convert_memberships(resolved)?.effective_for(principal)
        })
    }
}

fn convert_memberships(
    resolved: ResolvedPrincipalMemberships,
) -> crate::error::Result<Memberships> {
    let mut organizations = Vec::with_capacity(resolved.organizations.len());
    for org in resolved.organizations {
        let mut roles = Vec::with_capacity(org.role_names.len());
        for raw in org.role_names {
            roles.push(OrganizationRole::from_stored(&raw)?);
        }
        organizations.push(OrganizationMembership {
            organization: org.organization,
            roles,
        });
    }

    let mut projects = Vec::with_capacity(resolved.projects.len());
    for proj in resolved.projects {
        let mut roles = Vec::with_capacity(proj.role_names.len());
        for raw in proj.role_names {
            if let Some(role) = parse_builtin_project_role(&raw) {
                roles.push(role);
            }
        }
        projects.push(ProjectMembership {
            project: proj.project,
            roles,
        });
    }

    Ok(Memberships {
        instance_admin: resolved.is_instance_admin,
        organizations,
        projects,
    })
}

/// Maps the 5 built-in project role slugs to [`ProjectRole`]. Custom roles in
/// `public.roles` carry document grants (M5 G1) and hold no built-in
/// management permissions until task MU3 integrates custom management grants.
pub(super) fn parse_builtin_project_role(name: &str) -> Option<ProjectRole> {
    BuiltinRole::named(name).map(ProjectRole::from)
}
