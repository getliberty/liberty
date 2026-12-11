//! The console reads of an organization or a project: which ones a
//! caller's standing lets it run there, and the least built-in role that
//! lets anyone run each. Both come from the catalog rows and the one
//! requirement check the pipeline applies (`policy::meets`), so a front end
//! shows them without a second copy of the role table; the pipeline still
//! checks every call.

use schemars::JsonSchema;
use serde::Serialize;

use crate::catalog::{CatalogEntry, CommandName, TargetLevel, catalog};
use crate::policy::{SoleRole, Standing, least_role, meets};

/// A console read of an organization or a project, and the least built-in
/// role that lets a caller run it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadRequirement {
    /// The command (`cors.list`).
    #[schemars(with = "String")]
    pub command: CommandName,
    /// The least built-in role whose holder alone may run it there, or
    /// `null` when no role lets anyone (instance administration only).
    pub needs: Option<RequiredRole>,
}

/// A built-in role, at the level it is held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequiredRole {
    /// A role in the project, or in the project's organization.
    pub level: RoleLevel,
    /// Its name (`developer`).
    pub role: String,
}

/// Where a built-in role is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RoleLevel {
    /// A project role.
    Project,
    /// An organization role.
    Organization,
}

/// The tenant a console read targets: an organization, or a project with
/// its datasets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tenant {
    Organization,
    Project,
}

impl Tenant {
    const fn of(level: TargetLevel) -> Option<Self> {
        match level {
            TargetLevel::Organization => Some(Self::Organization),
            TargetLevel::Project | TargetLevel::Dataset => Some(Self::Project),
            TargetLevel::Instance => None,
        }
    }
}

/// Which console commands to include: reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Read,
    Write,
}

impl Scope {
    fn matches(self, entry: &CatalogEntry) -> bool {
        match self {
            Self::Read => entry.is_console_read(),
            Self::Write => entry.is_console_write(),
        }
    }
}

/// The console commands of `scope` on organizations and projects, in catalog order.
fn tenant_commands(scope: Scope) -> impl Iterator<Item = (Tenant, &'static CatalogEntry)> {
    catalog()
        .iter()
        .filter(move |entry| scope.matches(entry))
        .filter_map(|entry| Tenant::of(entry.target_level()).map(|tenant| (tenant, entry)))
}

/// The console commands of `scope` at `tenant` that `standing` lets the caller run,
/// in catalog order: O(commands).
pub(super) fn allowed(scope: Scope, tenant: Tenant, standing: Standing<'_>) -> Vec<CommandName> {
    tenant_commands(scope)
        .filter(|&(at, entry)| at == tenant && meets(entry.requires(), standing))
        .map(|(_, entry)| entry.name())
        .collect()
}

/// Every console command of `scope` on an organization or a project with the least
/// role that lets a caller run it: O(commands × roles).
pub(super) fn requirements(scope: Scope) -> Vec<ReadRequirement> {
    tenant_commands(scope)
        .map(|(_, entry)| ReadRequirement {
            command: entry.name(),
            needs: least_role(entry.requires(), entry.target_level()).map(required),
        })
        .collect()
}

fn required(role: SoleRole) -> RequiredRole {
    match role {
        SoleRole::Project(role) => RequiredRole {
            level: RoleLevel::Project,
            role: role.name().to_owned(),
        },
        SoleRole::Organization(role) => RequiredRole {
            level: RoleLevel::Organization,
            role: role.name().to_owned(),
        },
    }
}
