//! [`User`] and [`AuthPrincipal`]: the authenticated principal behind an
//! [`Identity`](super::Identity), backed by an `Arc` so cloning an identity
//! per request bumps a refcount instead of copying strings.

use std::sync::Arc;

use liberty_core::{PrincipalId, RobotId, UserId};

use crate::session::SESSION_PROVIDER;
use crate::token::{TOKEN_PROVIDER, TOKEN_USER_PREFIX};

/// Who an authenticated data-plane [`User`] acts as: a stored
/// [`PrincipalId`] (a human session user or a robot token, shared with
/// `liberty-store` and `liberty-manage`) or a synthetic dev-mode user.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuthPrincipal {
    /// A stored human user or robot (`public.users` / `public.robots`).
    Stored(PrincipalId),
    /// A synthetic dev-mode user (`DevTokenAuthenticator`).
    Dev(Box<str>),
}

/// An authenticated user (the `/users/me` fields Liberty knows), backed by
/// an `Arc` so cloning an [`Identity`](super::Identity) per request bumps a
/// refcount instead of copying strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User(Arc<UserInner>);

#[derive(Debug, PartialEq, Eq)]
struct UserInner {
    principal: AuthPrincipal,
    /// Wire `$identity` / `User.id` text (`<user_id>`, `robot-<robot_id>`, or dev id).
    wire_id: Box<str>,
    name: Box<str>,
    email: Box<str>,
    profile_image: Option<Box<str>>,
    provider: Box<str>,
}

impl User {
    /// A stored human user proved by a password/OIDC session or direct
    /// project membership.
    pub fn session(id: UserId, name: impl Into<Box<str>>, email: impl Into<Box<str>>) -> Self {
        let wire_id: Box<str> = id.as_str().into();
        Self(Arc::new(UserInner {
            principal: AuthPrincipal::Stored(PrincipalId::User(id)),
            wire_id,
            name: name.into(),
            email: email.into(),
            profile_image: None,
            provider: SESSION_PROVIDER.into(),
        }))
    }

    /// A stored robot proved by an API token or direct project membership.
    /// Its wire id carries [`TOKEN_USER_PREFIX`].
    pub fn robot(id: RobotId, label: impl Into<Box<str>>) -> Self {
        let wire_id: Box<str> = format!("{TOKEN_USER_PREFIX}{}", id.as_str()).into();
        Self(Arc::new(UserInner {
            principal: AuthPrincipal::Stored(PrincipalId::Robot(id)),
            wire_id,
            name: label.into(),
            email: "".into(),
            profile_image: None,
            provider: TOKEN_PROVIDER.into(),
        }))
    }

    /// A synthetic dev-mode user (`DevTokenAuthenticator`).
    pub fn dev(
        id: impl Into<Box<str>>,
        name: impl Into<Box<str>>,
        email: impl Into<Box<str>>,
        provider: impl Into<Box<str>>,
    ) -> Self {
        let wire_id = id.into();
        Self(Arc::new(UserInner {
            principal: AuthPrincipal::Dev(wire_id.clone()),
            wire_id,
            name: name.into(),
            email: email.into(),
            profile_image: None,
            provider: provider.into(),
        }))
    }

    /// Attaches an avatar URL to this user.
    #[must_use]
    pub fn with_profile_image(self, url: impl Into<Box<str>>) -> Self {
        Self(Arc::new(UserInner {
            principal: self.0.principal.clone(),
            wire_id: self.0.wire_id.clone(),
            name: self.0.name.clone(),
            email: self.0.email.clone(),
            profile_image: Some(url.into()),
            provider: self.0.provider.clone(),
        }))
    }

    /// The typed principal behind this user.
    pub fn principal(&self) -> &AuthPrincipal {
        &self.0.principal
    }

    /// The wire user id (`$identity` in grant filters, `id` in `/users/me`).
    pub fn id(&self) -> &str {
        &self.0.wire_id
    }

    /// The display name.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// The e-mail address.
    pub fn email(&self) -> &str {
        &self.0.email
    }

    /// Avatar URL, if any.
    pub fn profile_image(&self) -> Option<&str> {
        self.0.profile_image.as_deref()
    }

    /// The login provider (`liberty-password`, `liberty-token`, `liberty-dev`).
    pub fn provider(&self) -> &str {
        &self.0.provider
    }

    /// The stored [`PrincipalId`], if this user is not a synthetic dev user.
    fn stored_principal(&self) -> Option<&PrincipalId> {
        match &self.0.principal {
            AuthPrincipal::Stored(principal) => Some(principal),
            AuthPrincipal::Dev(_) => None,
        }
    }

    /// The typed [`UserId`] when this user is a stored session/direct user;
    /// `None` for robots and dev users.
    pub fn session_user_id(&self) -> Option<&UserId> {
        let PrincipalId::User(id) = self.stored_principal()? else {
            return None;
        };
        Some(id)
    }

    /// The typed [`RobotId`] when this user is a robot token; `None` for
    /// human users and dev users.
    pub fn robot_id(&self) -> Option<&RobotId> {
        let PrincipalId::Robot(id) = self.stored_principal()? else {
            return None;
        };
        Some(id)
    }

    /// Whether this user is a robot token.
    pub fn is_robot(&self) -> bool {
        self.robot_id().is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::{PrincipalId, RobotId, UserId};

    use super::{AuthPrincipal, User};
    use crate::session::SESSION_PROVIDER;
    use crate::token::{TOKEN_PROVIDER, TOKEN_USER_PREFIX};

    #[test]
    fn user_clone_shares_the_underlying_allocation() {
        let user = User::session("u-alice".parse().unwrap(), "Alice", "alice@example.test");
        let cloned = user.clone();
        assert!(Arc::ptr_eq(&user.0, &cloned.0));
    }

    #[test]
    fn user_variants_carry_typed_principals_and_wire_fields() {
        let uid: UserId = "u-alice".parse().unwrap();
        let session = User::session(uid.clone(), "Alice", "alice@example.test");
        assert_eq!(
            session.principal(),
            &AuthPrincipal::Stored(PrincipalId::User(uid.clone()))
        );
        assert_eq!(session.id(), "u-alice");
        assert_eq!(session.name(), "Alice");
        assert_eq!(session.email(), "alice@example.test");
        assert_eq!(session.profile_image(), None);
        assert_eq!(session.provider(), SESSION_PROVIDER);
        assert_eq!(session.session_user_id(), Some(&uid));
        assert_eq!(session.robot_id(), None);
        assert!(!session.is_robot());

        let with_avatar = session.clone().with_profile_image("https://img.test/a.png");
        assert_eq!(with_avatar.profile_image(), Some("https://img.test/a.png"));
        assert_eq!(with_avatar.id(), "u-alice");
        assert_eq!(with_avatar.name(), "Alice");
        assert_eq!(with_avatar.email(), "alice@example.test");
        assert_eq!(with_avatar.provider(), SESSION_PROVIDER);
        assert_eq!(with_avatar.session_user_id(), Some(&uid));

        let rid: RobotId = "rob-1".parse().unwrap();
        let robot = User::robot(rid.clone(), "Deploy Bot");
        assert_eq!(
            robot.principal(),
            &AuthPrincipal::Stored(PrincipalId::Robot(rid.clone()))
        );
        assert_eq!(robot.id(), format!("{TOKEN_USER_PREFIX}rob-1"));
        assert_eq!(robot.name(), "Deploy Bot");
        assert_eq!(robot.email(), "");
        assert_eq!(robot.profile_image(), None);
        assert_eq!(robot.provider(), TOKEN_PROVIDER);
        assert_eq!(robot.session_user_id(), None);
        assert_eq!(robot.robot_id(), Some(&rid));
        assert!(robot.is_robot());

        let dev = User::dev("dev.user", "Dev", "dev@example.test", "liberty-dev");
        assert_eq!(dev.principal(), &AuthPrincipal::Dev("dev.user".into()));
        assert_eq!(dev.id(), "dev.user");
        assert_eq!(dev.name(), "Dev");
        assert_eq!(dev.email(), "dev@example.test");
        assert_eq!(dev.provider(), "liberty-dev");
        assert_eq!(dev.session_user_id(), None);
        assert_eq!(dev.robot_id(), None);
        assert!(!dev.is_robot());
    }
}
