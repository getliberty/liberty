//! [`Identity`]: the authenticated principal and project roles of a request.

use std::sync::Arc;

use liberty_core::{ProjectId, RobotId, UserId};
use liberty_store::{DirectProjectMember, StoreError};

use super::user::User;
use crate::authenticator::AuthError;
use crate::grants::RoleName;
use crate::role::{Role, parse_stored_role};
use crate::token::robot_identity;

/// The principal of a request: a user with a role, or anonymous.
///
/// Cloning is O(1): both [`User`] and `role_names` are reference-counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The user; `None` for anonymous requests.
    pub user: Option<User>,
    /// The project role tier (`Role::Administrator` only for the built-in
    /// `"administrator"` role).
    pub role: Role,
    /// All explicit roles, highest precedence first. Empty for an implicit
    /// tier (dev login) or no membership. Shared across cached requests.
    pub role_names: Arc<[RoleName]>,
}

impl Identity {
    /// Resolve a live direct project member with the same role and identity
    /// rules as a session or API token. This maps roles, it does not authenticate.
    pub fn from_direct_member(member: DirectProjectMember) -> Result<Self, AuthError> {
        match member {
            DirectProjectMember::User {
                id,
                name,
                email,
                role,
            } => Self::for_user(&id, name, email, Some(&role)).map_err(AuthError::Lookup),
            DirectProjectMember::Robot { id, label, roles } => robot_identity(&id, label, &roles),
        }
    }

    /// The local user identity. Global sessions have no project role.
    pub(crate) fn for_user(
        id: &UserId,
        name: String,
        email: String,
        role_name: Option<&str>,
    ) -> Result<Self, StoreError> {
        let (role, role_names) = match role_name {
            None => (Role::Anonymous, Arc::default()),
            Some(raw) => {
                let parsed = parse_stored_role("memberships.role_name", raw)?;
                (parsed.role, Arc::from([parsed.name]))
            }
        };
        Ok(Self {
            user: Some(User::session(id.clone(), name, email)),
            role,
            role_names,
        })
    }

    /// The anonymous identity.
    pub fn anonymous() -> Self {
        Self {
            user: None,
            role: Role::Anonymous,
            role_names: Arc::default(),
        }
    }

    /// Whether the request carries valid credentials.
    pub fn is_authenticated(&self) -> bool {
        self.user.is_some()
    }

    /// Whether this identity holds a role where it was resolved: a member's
    /// session, a project token or a robot. A session on the global host,
    /// or on a project its user is no member of (owner decisions F6),
    /// holds none.
    pub fn holds_role(&self) -> bool {
        self.is_authenticated() && self.role != Role::Anonymous
    }

    /// Who this identity acts as in `project`, the project its credentials
    /// were checked for: a stranger (signed in, holding no role there) acts
    /// as [`Self::anonymous`], so every read serves it exactly as an
    /// anonymous caller (decision `2026-12-18-session-admission-fix`). With
    /// no project (the global host) a session is user-wide and kept.
    #[must_use]
    pub fn in_project(self, project: Option<&ProjectId>) -> Self {
        if project.is_some() && !self.holds_role() {
            Self::anonymous()
        } else {
            self
        }
    }

    /// Whether this identity is an authenticated built-in project
    /// administrator (never true for custom roles).
    pub fn is_administrator(&self) -> bool {
        self.role == Role::Administrator && self.has_exact_role()
    }

    /// A named custom or robot role cannot use its fallback tier's project grants.
    pub(crate) fn has_exact_role(&self) -> bool {
        self.is_authenticated()
            && self
                .role_names
                .first()
                .is_none_or(|name| name.as_str() == self.role.name())
    }

    /// The typed [`UserId`] a password/OIDC session proves; `None` for
    /// anonymous, robot and dev identities.
    pub fn session_user_id(&self) -> Option<&UserId> {
        self.user.as_ref().and_then(User::session_user_id)
    }

    /// The authenticated user's id (bound to `$identity` and `identity()` in
    /// grant filters), or `None` for anonymous callers.
    pub fn user_id(&self) -> Option<&str> {
        self.user.as_ref().map(User::id)
    }

    /// Every assigned role, including the implicit tier of a dev login.
    pub fn role_names(&self) -> impl Iterator<Item = &str> {
        let implicit =
            (self.role_names.is_empty() && self.role != Role::Anonymous).then(|| self.role.name());
        self.role_names.iter().map(RoleName::as_str).chain(implicit)
    }

    /// Whether a robot token proved this identity.
    pub fn is_robot(&self) -> bool {
        self.user.as_ref().is_some_and(User::is_robot)
    }

    /// The typed [`RobotId`] a robot token proved; `None` for a person, dev
    /// user or anonymous caller.
    pub fn robot_id(&self) -> Option<&RobotId> {
        self.user.as_ref().and_then(User::robot_id)
    }

    /// Names for project permission checks, applying the same robot
    /// ceiling as the management service to each assignment.
    pub fn project_role_names(&self) -> impl Iterator<Item = &str> {
        let robot = self.is_robot();
        self.role_names().map(move |name| {
            if robot && let Some(tier) = Role::robot_ceiling(name) {
                tier.name()
            } else {
                name
            }
        })
    }

    /// The primary role for display. Authorization must consider all roles.
    pub fn role_name(&self) -> Option<RoleName> {
        self.role_names
            .first()
            .cloned()
            .or_else(|| self.role.role_name())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::UserId;

    use super::{Identity, User};
    use crate::role::Role;

    #[test]
    fn identity_accessors_report_typed_principals() {
        let uid: UserId = "u-alice".parse().unwrap();
        let identity = Identity {
            user: Some(User::session(uid.clone(), "Alice", "alice@example.test")),
            role: Role::Editor,
            role_names: Arc::default(),
        };
        assert_eq!(identity.session_user_id(), Some(&uid));
        assert_eq!(identity.user_id(), Some("u-alice"));
        assert_eq!(identity.robot_id(), None);
        assert!(!identity.is_robot());
        assert_eq!(Identity::anonymous().session_user_id(), None);
        assert_eq!(Identity::anonymous().robot_id(), None);
    }
}
