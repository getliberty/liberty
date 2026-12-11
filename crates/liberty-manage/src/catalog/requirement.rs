//! What authorizes a command: a catalog row's [`Requirement`], which the
//! pipeline checks before the command runs (`policy::authorize`). A command
//! that shows a section only to a caller who may run another command (the
//! project overview) asks that command's row for its grant
//! ([`Requirement::permission`]) instead of naming the grant again.

use liberty_core::ContentMcpPolicy;

use crate::policy::{Action, Resource, ResourcePermission};

/// What authorizes a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Requirement {
    /// Direct project membership followed by dataset and document grants.
    ContentRead,
    /// Direct project membership, document write grants, and a project Content
    /// MCP ceiling (and remote grant consent) at or above the given level.
    ContentWrite(ContentMcpPolicy),
    /// A grant the principal holds on the target.
    Grant(ResourcePermission),
    /// A data-plane project permission held through direct membership.
    ProjectPermission(liberty_auth::ProjectPermission),
    /// A list over the instance: it answers only the organizations or
    /// projects on which the principal holds this grant.
    FilterByGrant(ResourcePermission),
    /// Liberty instance administration (organization create, keys, the
    /// audit log, webhook networks): a grant outside Sanity's permission
    /// model, never stored in or answered as a Sanity role grant.
    InstanceAdmin(Action),
    /// The credential the call presents is itself the authority: a robot
    /// rotating its own token, an invitee accepting with the invite code.
    Holder,
    /// Only the in-process `liberty` CLI, run by whoever can reach the
    /// database with the server's credentials.
    LocalOperator,
}

impl Requirement {
    /// The grant a [`Grant`](Self::Grant) or
    /// [`FilterByGrant`](Self::FilterByGrant) row names; `None` for every
    /// other requirement, which no held grant meets alone.
    pub const fn permission(self) -> Option<ResourcePermission> {
        match self {
            Self::Grant(permission) | Self::FilterByGrant(permission) => Some(permission),
            Self::ContentRead
            | Self::ContentWrite(_)
            | Self::ProjectPermission(_)
            | Self::InstanceAdmin(_)
            | Self::Holder
            | Self::LocalOperator => None,
        }
    }

    /// The minimum Content MCP policy required by a content command, or `None`
    /// for non-content management commands.
    pub const fn required_content_policy(self) -> Option<ContentMcpPolicy> {
        match self {
            Self::ContentRead => Some(ContentMcpPolicy::Read),
            Self::ContentWrite(level) => Some(level),
            Self::Grant(_)
            | Self::ProjectPermission(_)
            | Self::FilterByGrant(_)
            | Self::InstanceAdmin(_)
            | Self::Holder
            | Self::LocalOperator => None,
        }
    }
}

pub(crate) const fn grant(resource: Resource, action: Action) -> Requirement {
    Requirement::Grant(ResourcePermission { resource, action })
}
