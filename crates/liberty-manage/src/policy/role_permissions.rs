//! The built-in roles and their management grants.
//!
//! **HUMAN REVIEW, OWNER APPROVAL needed** (plan Q21): only the two
//! administrator rows are quoted from Sanity's role reference; every other
//! row is inferred from its comparison table.
//!
//! Only resources Liberty serves appear. The quoted administrator rows
//! also hold `sanity.project.{tags, usage, notification-settings,
//! blueprints}`, `sanity.all-documents` and `sanity.organization.roles`,
//! which Liberty does not serve (research §4).

use std::str::FromStr;

use liberty_auth::{BuiltinRole, ProjectPermission, Role};

use crate::policy::permission::Action::{
    Attach, Billing, Create, CreateSession, Delete, DeployStudio, Detach, Invite, Manage, Read,
    Update,
};
use crate::policy::permission::Resource::{
    Organization, OrganizationMembers, OrganizationProjects, OrganizationTokens, Project,
    ProjectCors, ProjectDatasets, ProjectGraphql, ProjectMembers, ProjectRoles, ProjectTokens,
    ProjectWebhooks,
};
use crate::policy::permission::{ResourcePermission, UnknownPermissionName, named};
use crate::policy::permission_set::PermissionSet;

/// A built-in project role: the management side of a [`BuiltinRole`],
/// which holds its name (`name()`, `FromStr`), so the five names have one
/// home. unverified: settle with fixture `mgmt-builtin-roles` (Sanity
/// publishes only `administrator` and `viewer` as slugs; the others are the
/// lowercase titles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectRole {
    /// Full control of the project.
    Administrator,
    /// Infrastructure; invites members and changes their roles below
    /// administrator, without removing them.
    Developer,
    /// Edits content; reads the project, members, roles and datasets.
    Editor,
    /// Drafts content; reads members and roles.
    Contributor,
    /// Reads.
    Viewer,
}

impl ProjectRole {
    /// Every value, in [`BuiltinRole::ALL`] order.
    pub const ALL: &[Self] = &[
        Self::Administrator,
        Self::Developer,
        Self::Editor,
        Self::Contributor,
        Self::Viewer,
    ];

    /// The built-in role this is the management side of.
    pub const fn builtin(self) -> BuiltinRole {
        match self {
            Self::Administrator => BuiltinRole::Administrator,
            Self::Developer => BuiltinRole::Developer,
            Self::Editor => BuiltinRole::Editor,
            Self::Contributor => BuiltinRole::Contributor,
            Self::Viewer => BuiltinRole::Viewer,
        }
    }

    /// Sanity's name ([`BuiltinRole::name`]).
    pub const fn name(self) -> &'static str {
        self.builtin().name()
    }

    /// Whether a direct member holding this role may use the data-plane
    /// `permission` on its project (the HTTP API's own role tiers).
    pub(crate) const fn may_in_project(self, permission: ProjectPermission) -> bool {
        self.builtin().tier().may_in_project(permission)
    }
}

impl From<BuiltinRole> for ProjectRole {
    fn from(role: BuiltinRole) -> Self {
        match role {
            BuiltinRole::Administrator => Self::Administrator,
            BuiltinRole::Developer => Self::Developer,
            BuiltinRole::Editor => Self::Editor,
            BuiltinRole::Contributor => Self::Contributor,
            BuiltinRole::Viewer => Self::Viewer,
        }
    }
}

impl FromStr for ProjectRole {
    type Err = UnknownPermissionName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        BuiltinRole::named(name)
            .map(Self::from)
            .ok_or_else(|| UnknownPermissionName::Role(name.to_owned()))
    }
}

named! {
    /// A built-in organization role (plan Q17).
    OrganizationRole, Role {
        /// Full control of the organization, its members and robots, and
        /// the members of every project in it.
        Administrator = "administrator",
        /// Sees the organization; sees a project only through membership of
        /// it.
        Member = "member",
    }
}

/// Management wire actions for the same project permissions that HTTP
/// checks. Evaluated at compile time for each infrastructure tier.
const fn infrastructure(role: Role) -> PermissionSet {
    let mut grants = PermissionSet::of(&[
        (Project, &[Update, CreateSession]),
        (ProjectTokens, &[Create, Read, Delete]),
        (ProjectCors, &[Create, Read, Delete]),
        (ProjectWebhooks, &[Create, Read, Update, Delete]),
    ]);
    if role.may_in_project(ProjectPermission::ManageDatasets) {
        grants = grants.union(PermissionSet::of(&[(
            ProjectDatasets,
            &[Create, Update, Delete],
        )]));
    }
    if role.may_in_project(ProjectPermission::ManageGraphql) {
        grants = grants.union(PermissionSet::of(&[(ProjectGraphql, &[Manage])]));
    }
    if role.may_in_project(ProjectPermission::ManageSchemas) {
        grants = grants.union(PermissionSet::of(&[(Project, &[DeployStudio])]));
    }
    PROJECT_READER.union(grants)
}

/// Quoted from Sanity's role reference (research §4, `D:roles-ref`).
const PROJECT_ADMINISTRATOR: PermissionSet =
    infrastructure(Role::Administrator).union(PermissionSet::of(&[
        (Project, &[Delete]),
        (ProjectMembers, &[Invite, Update, Delete]),
        (ProjectRoles, &[Create, Update, Delete]),
    ]));

/// Invites members and changes their roles, never removes one (Sanity's
/// role reference; decision `2026-12-18-owner-decisions-resolved`, F2): the
/// role ceiling (`role_ceiling.rs`) keeps every role it assigns below
/// administrator.
const PROJECT_DEVELOPER: PermissionSet = infrastructure(Role::Developer)
    .union(PermissionSet::of(&[(ProjectMembers, &[Invite, Update])]));

/// unverified: settle with fixture `mgmt-builtin-roles`. Editor,
/// contributor and viewer: "Project Details should be set to read",
/// members and roles "Read-only". Sanity's editor "can modify existing
/// datasets, but cannot create new ones"; least privilege until the
/// fixture, it reads them only: `datasets/update` sets a dataset's
/// `aclMode`, so it could make a private dataset public.
const PROJECT_READER: PermissionSet = PermissionSet::of(&[
    (Project, &[Read]),
    (ProjectMembers, &[Read]),
    (ProjectRoles, &[Read]),
    (ProjectDatasets, &[Read]),
]);

/// Quoted from Sanity's role reference (research §4, `D:roles-ref`).
const ORGANIZATION_ADMINISTRATOR: PermissionSet = PermissionSet::of(&[
    (Organization, &[Read, Update, Delete, Billing]),
    (OrganizationProjects, &[Read, Attach, Detach]),
    (OrganizationMembers, &[Read, Delete, Update, Invite]),
    (OrganizationTokens, &[Read, Create, Delete]),
    (ProjectMembers, &[Read, Delete, Update, Invite]),
    (Project, &[Read, DeployStudio]),
]);

/// unverified: settle with fixture `mgmt-builtin-roles` (plan Q17).
const ORGANIZATION_MEMBER: PermissionSet = PermissionSet::of(&[(Organization, &[Read])]);

/// Whether a role holding `grants`, which reads every document of its
/// project's datasets when `reads_every_document`, may hold them: a role
/// that may see or change a project's webhooks must read every document
/// (decision `2026-12-18-webhook-and-query-access`). A hook's rule runs
/// over every document and its messages and attempt logs show what it
/// sent, so a webhook grant is a read of the whole dataset. O(1).
const fn keeps_webhook_reads(grants: PermissionSet, reads_every_document: bool) -> bool {
    let mut held = false;
    let actions = [Create, Read, Update, Delete];
    let mut at = 0;
    while at < actions.len() {
        let action = actions[at];
        held |= grants.contains(ResourcePermission {
            resource: ProjectWebhooks,
            action,
        });
        at += 1;
    }
    !held || reads_every_document
}

/// Whether a role holding `grants`, which reads every document of its
/// project's datasets when `reads_every_document`, may hold
/// `ProjectDatasets: Create`: `dataset.fork` creates a new dataset (potentially
/// with a different visibility) cloned from an existing one, so every role
/// holding `ProjectDatasets: Create` must already read every document. O(1).
const fn keeps_dataset_create_reads(grants: PermissionSet, reads_every_document: bool) -> bool {
    !grants.contains(ResourcePermission {
        resource: ProjectDatasets,
        action: Create,
    }) || reads_every_document
}

/// The webhook ([`keeps_webhook_reads`]) and dataset-create
/// ([`keeps_dataset_create_reads`]) invariants, checked for every role when
/// this table compiles. An organization role reads no document of its own, so
/// it holds neither grant. Custom roles hold no management grants yet
/// (`principal/store_adapter.rs`, task MU3): when they do, their definition
/// must pass the same checks.
const _: () = {
    let mut at = 0;
    while at < ProjectRole::ALL.len() {
        let role = ProjectRole::ALL[at];
        let reads = role.builtin().reads_every_document();
        assert!(
            keeps_webhook_reads(role.permissions(), reads),
            "a role that may see webhooks must read every document"
        );
        assert!(
            keeps_dataset_create_reads(role.permissions(), reads),
            "a role that may create/fork datasets must read every document"
        );
        at += 1;
    }
    assert!(keeps_webhook_reads(ORGANIZATION_ADMINISTRATOR, false));
    assert!(keeps_webhook_reads(ORGANIZATION_MEMBER, false));
    assert!(keeps_dataset_create_reads(
        ORGANIZATION_ADMINISTRATOR,
        false
    ));
    assert!(keeps_dataset_create_reads(ORGANIZATION_MEMBER, false));
};

impl ProjectRole {
    /// The management grants the role holds on its project.
    pub const fn permissions(self) -> PermissionSet {
        match self {
            Self::Administrator => PROJECT_ADMINISTRATOR,
            Self::Developer => PROJECT_DEVELOPER,
            Self::Editor | Self::Contributor | Self::Viewer => PROJECT_READER,
        }
    }

    /// The document permissions the role gives on its project: its
    /// permission tier's (`liberty_auth::Role`, the one role table).
    pub(crate) fn documents(self) -> liberty_auth::PermissionSet {
        liberty_auth::PermissionSet::from_slice(self.builtin().tier().permissions())
    }
}

impl OrganizationRole {
    /// The management grants the role holds on its organization and, for
    /// `sanity.project*` grants, on every project of it.
    pub const fn permissions(self) -> PermissionSet {
        match self {
            Self::Administrator => ORGANIZATION_ADMINISTRATOR,
            Self::Member => ORGANIZATION_MEMBER,
        }
    }

    /// The role `organization_memberships.role_name` holds: only built-in
    /// names are ever written, so another one is a value the store never
    /// wrote.
    pub(crate) fn from_stored(raw: &str) -> Result<Self, liberty_store::StoreError> {
        Self::from_str(raw).map_err(|error| liberty_store::StoreError::InvalidStoredValue {
            column: "organization_memberships.role_name",
            value: raw.to_owned(),
            reason: error.to_string(),
        })
    }

    /// The role an input names, or why it is refused (a role is one of the
    /// fixed names, so the refusal lists them).
    pub(crate) fn from_input(raw: &str) -> Result<Self, crate::error::ValidationError> {
        Self::from_str(raw).map_err(|error| crate::error::ValidationError::Field {
            field: "role",
            reason: format!("{error}: must be `administrator` or `member`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A role that may see or change webhooks reads every document; one
    /// that does not is refused, whatever webhook action it holds.
    #[test]
    fn webhook_grants_need_every_document_read() {
        for action in [Create, Read, Update, Delete] {
            let hooks = PermissionSet::of(&[(ProjectWebhooks, &[action])]);
            assert!(keeps_webhook_reads(hooks, true), "{action:?}");
            assert!(!keeps_webhook_reads(hooks, false), "{action:?}");
        }
        assert!(
            keeps_webhook_reads(PROJECT_READER, false),
            "no webhook grant"
        );
        for role in ProjectRole::ALL {
            assert!(
                keeps_webhook_reads(role.permissions(), role.builtin().reads_every_document()),
                "{role:?}"
            );
            assert!(
                keeps_dataset_create_reads(
                    role.permissions(),
                    role.builtin().reads_every_document()
                ),
                "{role:?}"
            );
        }
    }

    /// Any role holding `ProjectDatasets: Create` (which authorizes
    /// `dataset.fork`) must also read every document.
    #[test]
    fn dataset_create_grants_need_every_document_read() {
        let create = PermissionSet::of(&[(ProjectDatasets, &[Create])]);
        assert!(keeps_dataset_create_reads(create, true));
        assert!(!keeps_dataset_create_reads(create, false));
        assert!(keeps_dataset_create_reads(PROJECT_READER, false));
        for role in ProjectRole::ALL {
            assert!(
                keeps_dataset_create_reads(
                    role.permissions(),
                    role.builtin().reads_every_document()
                ),
                "{role:?}"
            );
        }
    }
}
