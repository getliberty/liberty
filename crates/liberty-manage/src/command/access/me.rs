//! `principal.me`: who the caller is, the roles it holds, the roles the
//! role ceiling lets it hand out, and the console reads it may run in each
//! of its organizations and projects. Like `permission.list`, the presented
//! credential is the authority: the answer names only the caller's own
//! memberships.
//!
//! The assignable roles come from the one rule every role change applies
//! (`RoleCeiling`), and the reads from the one requirement check every call
//! applies (`policy::meets`, `reads`), so a front end shows them as a hint
//! without a second copy of the ceiling or the role table; the command
//! itself still checks. Instance administration grants no tenant role and
//! never widens what is assignable or readable in a tenant. Human review:
//! tenancy, auth (what a caller learns of itself).

mod reads;

pub use reads::{ReadRequirement, RequiredRole, RoleLevel};

use std::future::ready;

use liberty_auth::PermissionSet as DocumentPermissions;
use liberty_core::{OrganizationId, ProjectId};
use liberty_store::StoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::catalog::CommandName;
use crate::policy::{
    AssignedRole, Memberships, OrganizationMembership, OrganizationRole, PermissionSet,
    ProjectMembership, ProjectRole, RoleCeiling, Standing as Held,
};
use crate::principal::Principal;
use crate::service::{Call, ManageTx, ReadCommand};
use reads::{Scope, Tenant};

/// `principal.me`: the calling user or robot and its standing.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {}

/// Whether the caller signs in as a person or presents a robot's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A person, by session.
    User,
    /// A robot, by API token.
    Robot,
}

/// The caller and the roles it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Standing {
    /// A person or a robot.
    pub kind: Kind,
    /// Its user or robot id.
    pub id: String,
    /// Whether it administers the Liberty instance. This lets it see
    /// every tenant; it grants no role in any of them.
    pub instance_admin: bool,
    /// Its organization memberships, by organization id.
    pub organizations: Vec<OrganizationStanding>,
    /// Its direct project memberships, by project id.
    pub projects: Vec<ProjectStanding>,
    /// Every console read of an organization or a project, and the least
    /// built-in role that lets a caller run it: the same for every caller.
    pub read_requirements: Vec<ReadRequirement>,
    /// Every console write of an organization or a project, and the least
    /// built-in role that lets a caller run it: the same for every caller.
    pub write_requirements: Vec<ReadRequirement>,
}

/// The caller's roles in one organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationStanding {
    /// The organization.
    pub organization: OrganizationId,
    /// Its role names there.
    pub roles: Vec<String>,
    /// The organization roles it may give, change or take away there.
    pub assignable_roles: Vec<String>,
    /// The console reads of the organization its roles let it run.
    #[schemars(with = "Vec<String>")]
    pub reads: Vec<CommandName>,
    /// The console reads of a project its organization roles alone let it
    /// run on every project of the organization: what holds on a project
    /// where it has no direct membership.
    #[schemars(with = "Vec<String>")]
    pub project_reads: Vec<CommandName>,
    /// The console writes of the organization its roles let it run.
    #[schemars(with = "Vec<String>")]
    pub writes: Vec<CommandName>,
    /// The console writes of a project its organization roles alone let it
    /// run on every project of the organization.
    #[schemars(with = "Vec<String>")]
    pub project_writes: Vec<CommandName>,
}

/// The caller's roles in one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStanding {
    /// The project.
    pub project: ProjectId,
    /// Its direct role names there.
    pub roles: Vec<String>,
    /// The built-in project roles it may give, change or take away there,
    /// counting what its organization roles hold on the project too.
    pub assignable_roles: Vec<String>,
    /// The console reads of the project it may run, counting what its
    /// organization roles hold on the project too.
    #[schemars(with = "Vec<String>")]
    pub reads: Vec<CommandName>,
    /// The console writes of the project it may run, counting what its
    /// organization roles hold on the project too.
    #[schemars(with = "Vec<String>")]
    pub writes: Vec<CommandName>,
}

impl ReadCommand for Get {
    fn read(
        self,
        call: &Call<'_>,
        _: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        ready(standing(call).map_err(Into::into))
    }
}

/// The caller's standing, from its memberships alone.
fn standing(call: &Call<'_>) -> Result<Standing, StoreError> {
    // A holder read: the local operator has no principal to describe,
    // and the catalog never offers this command on the CLI.
    let (Some(principal), Some(memberships)) = (call.principal(), call.memberships()) else {
        return Err(StoreError::Invariant("principal.me requires a principal"));
    };
    let held = memberships.indexed_grants();
    let organizations = memberships
        .organizations
        .iter()
        .map(|member| organization(memberships, member, held(&member.organization, None)))
        .collect();
    let projects = memberships
        .projects
        .iter()
        .map(|member| {
            // A project outside the scope contributes no organization grants.
            let held = call
                .scope()
                .project(&member.project)
                .map_or(PermissionSet::EMPTY, |project| {
                    held(&project.organization, Some(&member.project))
                });
            project(memberships, member, held)
        })
        .collect();
    let (kind, id) = match principal {
        Principal::User(user) => (Kind::User, user.as_str()),
        Principal::Robot(robot) => (Kind::Robot, robot.as_str()),
    };
    Ok(Standing {
        kind,
        id: id.to_owned(),
        instance_admin: memberships.instance_admin,
        organizations,
        projects,
        read_requirements: reads::requirements(Scope::Read),
        write_requirements: reads::requirements(Scope::Write),
    })
}

/// The standing of a caller holding `held` on `member`'s organization.
fn organization(
    memberships: &Memberships,
    member: &OrganizationMembership,
    held: PermissionSet,
) -> OrganizationStanding {
    let standing = Held::Member {
        instance_admin: memberships.instance_admin,
        held,
        project: None,
        memberships,
    };
    // Organization roles hold no document grants.
    let ceiling = RoleCeiling::of(held, DocumentPermissions::empty());
    OrganizationStanding {
        organization: member.organization.clone(),
        roles: names(member.roles.iter().map(|role| role.name())),
        assignable_roles: assignable(OrganizationRole::ALL, |role| {
            (role.name(), ceiling.admits_organization(role))
        }),
        reads: reads::allowed(Scope::Read, Tenant::Organization, standing),
        project_reads: reads::allowed(Scope::Read, Tenant::Project, standing),
        writes: reads::allowed(Scope::Write, Tenant::Organization, standing),
        project_writes: reads::allowed(Scope::Write, Tenant::Project, standing),
    }
}

/// The standing of a caller holding `held` on `member`'s project.
fn project(
    memberships: &Memberships,
    member: &ProjectMembership,
    held: PermissionSet,
) -> ProjectStanding {
    let standing = Held::Member {
        instance_admin: memberships.instance_admin,
        held,
        project: Some(&member.project),
        memberships,
    };
    let ceiling = RoleCeiling::of(held, memberships.documents_at(Some(&member.project)));
    ProjectStanding {
        project: member.project.clone(),
        roles: names(member.roles.iter().map(|role| role.name())),
        assignable_roles: assignable(ProjectRole::ALL, |role| {
            (role.name(), ceiling.admits(AssignedRole::Builtin(role)))
        }),
        reads: reads::allowed(Scope::Read, Tenant::Project, standing),
        writes: reads::allowed(Scope::Write, Tenant::Project, standing),
    }
}

fn names<'a>(roles: impl Iterator<Item = &'a str>) -> Vec<String> {
    roles.map(str::to_owned).collect()
}

/// The names of the roles of `all` the ceiling admits (`admitted`), in
/// their table order: O(roles).
fn assignable<R: Copy>(all: &[R], admitted: impl Fn(R) -> (&'static str, bool)) -> Vec<String> {
    all.iter()
        .map(|&each| admitted(each))
        .filter(|&(_, admits)| admits)
        .map(|(name, _)| name.to_owned())
        .collect()
}
