//! `DevTokenAuthenticator`: one configured token for one dev user,
//! compared by SHA-256 digest in constant time (`subtle`).
//!
//! **Security (human review):** the token is a user session token for the
//! dev user. It is accepted on the global host and for the projects it is
//! configured for, and refused for every other project. It never appears
//! in `Debug` output, and only its digest is kept by the authenticator.
//! It is at least [`DevToken::MIN_LEN`] bytes long, so it cannot be guessed
//! online; [`DevToken::generate`] makes one from 32 random bytes. Where the
//! token may be offered at all (loopback only) is the server's one guard
//! (`liberty-server` `config/bootstrap.rs`).

use std::collections::BTreeSet;
use std::sync::Arc;

use liberty_core::ProjectId;
use subtle::{Choice, ConstantTimeEq};

use crate::authenticator::{AuthError, AuthFuture, Authenticator, answered, reached};
use crate::credentials::Credentials;
use crate::identity::{Identity, User};
use crate::reach::{ProjectReach, ReachFuture};
use crate::role::Role;
use crate::secret::{Secret, SecretDigest, SecretTooShort};

/// A configured dev token: at least [`DevToken::MIN_LEN`] bytes of visible
/// ASCII (what a `Bearer` header can carry), never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct DevToken(Secret);

/// Why a configured dev token is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DevTokenError {
    /// The token is shorter than [`DevToken::MIN_LEN`] bytes.
    #[error("the dev token must be at least {} bytes long", DevToken::MIN_LEN)]
    TooShort,
    /// The token has a character a `Bearer` header cannot carry, so no
    /// request could ever present it.
    #[error("the dev token may only contain visible ASCII characters")]
    NotVisibleAscii,
}

impl DevToken {
    /// The shortest token accepted, in bytes: a token of random visible
    /// ASCII this long holds more than 128 bits, beyond online guessing.
    pub const MIN_LEN: usize = Secret::MIN_LEN;

    /// Validates `token`.
    pub fn new(token: String) -> Result<Self, DevTokenError> {
        let secret = Secret::new(token).map_err(|SecretTooShort| DevTokenError::TooShort)?;
        if !secret.expose().bytes().all(|b| b.is_ascii_graphic()) {
            return Err(DevTokenError::NotVisibleAscii);
        }
        Ok(Self(secret))
    }

    /// A fresh token: 32 bytes from the thread-local CSPRNG (`rand`,
    /// seeded from the OS), hex-encoded (64 characters).
    pub fn generate() -> Self {
        Self(Secret::generate())
    }

    /// The token text, for the one place that hands it out
    /// (`/auth/fetch` after a dev login).
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    fn digest(&self) -> SecretDigest {
        self.0.digest()
    }
}

/// Never prints the token.
impl std::fmt::Debug for DevToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Secret::fmt_redacted("DevToken", f)
    }
}

/// Accepts the dev token as the dev user (an administrator) on the global
/// host and in `projects`; anonymous requests pass as anonymous.
#[derive(Clone)]
pub struct DevTokenAuthenticator {
    token_sha256: SecretDigest,
    identity: Identity,
    projects: BTreeSet<ProjectId>,
}

impl DevTokenAuthenticator {
    /// The authenticator of `token`, which proves `user` in `projects`.
    pub fn new(token: &DevToken, user: User, projects: BTreeSet<ProjectId>) -> Self {
        Self {
            token_sha256: token.digest(),
            identity: Identity {
                user: Some(user),
                role: Role::Administrator,
                role_names: Arc::default(),
            },
            projects,
        }
    }

    /// Whether the token is valid where the request resolved to: the
    /// global host, or one of the configured projects.
    fn valid_for(&self, project: Option<&ProjectId>) -> bool {
        project.is_none_or(|project| self.projects.contains(project))
    }
}

/// Never prints the digest (a short token's digest can be brute-forced).
impl std::fmt::Debug for DevTokenAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevTokenAuthenticator")
            .field("token_sha256", &liberty_core::REDACTED)
            .field("identity", &self.identity)
            .field("projects", &self.projects)
            .finish()
    }
}

impl DevTokenAuthenticator {
    /// Whether `token` is the dev token, as a `subtle::Choice`, compared
    /// by digest in constant time ([`SecretDigest`]).
    fn matches(&self, token: SecretDigest) -> Choice {
        self.token_sha256.ct_eq(&token)
    }

    /// What `token` proves for `project`: `None` when it is not the dev
    /// token, else the dev user where the token is valid and
    /// [`AuthError::SessionNotFound`] elsewhere.
    pub(crate) fn check(
        &self,
        project: Option<&ProjectId>,
        token: SecretDigest,
    ) -> Option<Result<Identity, AuthError>> {
        let matches: bool = self.matches(token).into();
        matches.then(|| {
            if self.valid_for(project) {
                Ok(self.identity.clone())
            } else {
                Err(AuthError::SessionNotFound)
            }
        })
    }

    /// Where `token` is valid: `None` when it is not the dev token, else
    /// its configured projects as the dev user.
    pub(crate) fn reach_of(&self, token: SecretDigest) -> Option<ProjectReach> {
        let matches: bool = self.matches(token).into();
        matches.then(|| ProjectReach::Listed {
            projects: self.projects.clone(),
            identity: self.identity.clone(),
        })
    }
}

impl Authenticator for DevTokenAuthenticator {
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        answered(match credentials.digest() {
            None => Ok(Identity::anonymous()),
            Some(token) => self
                .check(project, token)
                .unwrap_or(Err(AuthError::SessionNotFound)),
        })
    }

    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        reached(Ok(match credentials.digest() {
            None => ProjectReach::Nowhere,
            Some(token) => self.reach_of(token).unwrap_or(ProjectReach::Nowhere),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "test-token-0123456789abcdefghijklmn";

    fn project(id: &str) -> ProjectId {
        id.parse().unwrap()
    }

    fn user() -> User {
        User::dev("u1", "Dev", "dev@example.test", "liberty-dev")
    }

    fn authenticator() -> DevTokenAuthenticator {
        DevTokenAuthenticator::new(
            &DevToken::new(TOKEN.into()).unwrap(),
            user(),
            BTreeSet::from([project("p1")]),
        )
    }

    fn bearer(token: &str) -> Credentials {
        Credentials::Bearer(token.into())
    }

    #[tokio::test]
    async fn the_token_proves_the_dev_user_as_administrator() {
        let identity = authenticator()
            .authenticate(Some(&project("p1")), &bearer(TOKEN))
            .await
            .unwrap();
        assert_eq!(identity.user, Some(user()));
        assert_eq!(identity.role, Role::Administrator);
        let global = authenticator().authenticate(None, &bearer(TOKEN)).await;
        assert!(global.is_ok_and(|identity| identity.is_authenticated()));
    }

    #[tokio::test]
    async fn wrong_tokens_and_other_projects_are_session_not_found() {
        let auth = authenticator();
        for (project, token) in [
            (Some(project("p1")), "test-token-0123456789abcdefghijklm"),
            (Some(project("p1")), "x"),
            (Some(project("p2")), TOKEN),
        ] {
            let refused = auth.authenticate(project.as_ref(), &bearer(token)).await;
            assert!(
                matches!(refused, Err(AuthError::SessionNotFound)),
                "{project:?} {token}: {refused:?}"
            );
        }
    }

    #[test]
    fn token_compare_is_constant_time_api() {
        // The comparison is typed as `subtle::Choice` (constant-time), and
        // a near miss in the first or last byte is rejected like any other.
        let auth = authenticator();
        let exact: Choice = auth.matches(SecretDigest::of(TOKEN));
        assert!(bool::from(exact));
        for near in [
            "Test-token-0123456789abcdefghijklmn",
            "test-token-0123456789abcdefghijklmo",
            "",
        ] {
            assert!(!bool::from(auth.matches(SecretDigest::of(near))), "{near}");
        }
    }

    #[tokio::test]
    async fn anonymous_stays_anonymous() {
        let identity = authenticator()
            .authenticate(Some(&project("p2")), &Credentials::Anonymous)
            .await
            .unwrap();
        assert_eq!(identity, Identity::anonymous());
    }

    #[test]
    fn tokens_must_be_bearer_compatible_and_never_print() {
        assert_eq!(
            DevToken::new(format!("a b{}", "c".repeat(DevToken::MIN_LEN))),
            Err(DevTokenError::NotVisibleAscii)
        );
        let token = DevToken::new(TOKEN.into()).unwrap();
        assert_eq!(format!("{token:?}"), "DevToken(<redacted>)");
        let shown = format!("{:?}", authenticator());
        assert!(!shown.contains(TOKEN), "{shown}");
        assert!(shown.contains("token_sha256: \"<redacted>\""), "{shown}");
    }

    #[test]
    fn short_tokens_are_refused() {
        for short in [String::new(), "x".into(), "a".repeat(DevToken::MIN_LEN - 1)] {
            assert_eq!(DevToken::new(short), Err(DevTokenError::TooShort));
        }
        assert!(DevToken::new("a".repeat(DevToken::MIN_LEN)).is_ok());
    }

    #[test]
    fn generated_tokens_are_valid_and_differ() {
        let (a, b) = (DevToken::generate(), DevToken::generate());
        assert_eq!(a.expose().len(), 64);
        assert_eq!(DevToken::new(a.expose().to_owned()), Ok(a.clone()));
        assert_ne!(a, b);
    }
}
