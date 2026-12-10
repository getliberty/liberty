//! Sanity's management permissions: resources and grant names exactly as
//! `/users/me/grants` spells them.
//! Each enum is one `named!` table: the variant, its Sanity name, and from
//! that `name()`, `FromStr` and `ALL`. Liberty's instance administration
//! is not a Sanity resource and is not here (`Requirement::InstanceAdmin`),
//! so it can never be stored in or answered as a Sanity role grant.

use std::fmt;
use std::str::FromStr;

/// A name that is not one of Sanity's permission resources, grant names or
/// built-in roles.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnknownPermissionName {
    /// Not a resource name (`sanity.project.cors`).
    #[error("unknown permission resource {0:?}")]
    Resource(String),
    /// Not a grant name (`read`, `deployStudio`).
    #[error("unknown permission action {0:?}")]
    Action(String),
    /// Not `<resource>/<action>`.
    #[error("a permission is `<resource>/<action>`, found {0:?}")]
    Shape(String),
    /// Not a built-in role name (`administrator`, `viewer`).
    #[error("unknown built-in role {0:?}")]
    Role(String),
}

/// Declares `$enum` with one variant per row, its Sanity `name()`, `ALL`
/// and `FromStr` (unknown names are `UnknownPermissionName::$unknown`).
macro_rules! named {
    ($(#[$doc:meta])* $enum:ident, $unknown:ident {
        $($(#[$variant_doc:meta])* $variant:ident = $name:literal,)*
    }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $enum {
            $($(#[$variant_doc])* $variant,)*
        }

        impl $enum {
            /// Every value, in table order.
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            /// Sanity's name.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }

        impl FromStr for $enum {
            type Err = UnknownPermissionName;

            fn from_str(name: &str) -> Result<Self, Self::Err> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.name() == name)
                    .ok_or_else(|| UnknownPermissionName::$unknown(name.to_owned()))
            }
        }
    };
}

pub(crate) use named;

named! {
    /// A Sanity permission resource that Liberty serves.
    Resource, Resource {
        /// The project itself.
        Project = "sanity.project",
        /// CORS origins.
        ProjectCors = "sanity.project.cors",
        /// Datasets.
        ProjectDatasets = "sanity.project.datasets",
        /// Deployed GraphQL APIs.
        ProjectGraphql = "sanity.project.graphql",
        /// Members and invitations.
        ProjectMembers = "sanity.project.members",
        /// Roles.
        ProjectRoles = "sanity.project.roles",
        /// Robot tokens.
        ProjectTokens = "sanity.project.tokens",
        /// Webhooks.
        ProjectWebhooks = "sanity.project.webhooks",
        /// The organization itself.
        Organization = "sanity.organization",
        /// The organization's projects (`attach` creates one in it).
        OrganizationProjects = "sanity.organization.projects",
        /// The organization's members.
        OrganizationMembers = "sanity.organization.members",
        /// The organization's robot tokens.
        OrganizationTokens = "sanity.organization.tokens",
    }
}

named! {
    /// A grant name. Sanity's are wider than CRUD: the CLI asks for
    /// `invite`, `manage` and `attach`, and the administrator roles hold the
    /// rest.
    Action, Action {
        /// Read.
        Read = "read",
        /// Create.
        Create = "create",
        /// Update.
        Update = "update",
        /// Delete.
        Delete = "delete",
        /// Invite members.
        Invite = "invite",
        /// Manage (GraphQL deploys).
        Manage = "manage",
        /// Attach a project to an organization.
        Attach = "attach",
        /// Detach a project from an organization.
        Detach = "detach",
        /// Deploy a Studio.
        DeployStudio = "deployStudio",
        /// Create a session.
        CreateSession = "createSession",
        /// Billing.
        Billing = "billing",
        /// Deploy (blueprints).
        Deploy = "deploy",
    }
}

/// Which tenant a resource belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceLevel {
    /// `sanity.organization*`.
    Organization,
    /// `sanity.project*`.
    Project,
}

impl Resource {
    /// The tenant level, read from the name's namespace.
    pub fn level(self) -> ResourceLevel {
        if self.name().starts_with("sanity.organization") {
            ResourceLevel::Organization
        } else {
            ResourceLevel::Project
        }
    }
}

/// One grant: `action` on `resource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourcePermission {
    /// The permission resource.
    pub resource: Resource,
    /// The grant name.
    pub action: Action,
}

impl fmt::Display for ResourcePermission {
    /// `sanity.project.cors/read`, the form Sanity's error messages use.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.resource.name(), self.action.name())
    }
}

impl FromStr for ResourcePermission {
    type Err = UnknownPermissionName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (resource, action) = text
            .split_once('/')
            .ok_or_else(|| UnknownPermissionName::Shape(text.to_owned()))?;
        Ok(Self {
            resource: resource.parse()?,
            action: action.parse()?,
        })
    }
}
