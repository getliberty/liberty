//! [`SessionAuthenticator`]: authenticates Bearer session tokens against
//! [`SessionSource`] (`public.sessions`), caches lookups via the shared
//! credential cache, and binds each project request to the user's membership
//! role on that project. Composed with `TokenAuthenticator` via
//! [`DataPlane`](crate::DataPlane). Human review: auth.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use liberty_core::telemetry::CacheTally;
use liberty_core::{AuthLimits, ProjectId, UserId};
use liberty_store::{ActiveSession, StoreError};

use super::source::SessionSource;
use crate::authenticator::{
    AuthError, Authenticator, bearer_authenticator_methods, cached_authenticator_methods, reached,
};
use crate::cache::{Accepted, Credential, CredentialCache};
use crate::credentials::Credentials;
use crate::generations::{AccessGenerations, SessionOf};
use crate::identity::Identity;
use crate::reach::{ProjectReach, ReachFuture};
use crate::secret::SecretDigest;

/// Login provider reported on `/users/me` for password-session identities.
pub const SESSION_PROVIDER: &str = "liberty-password";

/// Authenticates session tokens with project-scoped lookup bounds.
pub struct SessionAuthenticator<S> {
    source: S,
    cache: CredentialCache<Identity>,
}

impl<S: SessionSource> SessionAuthenticator<S> {
    /// Creates a session authenticator over `source` using `limits`' cache TTL,
    /// capacities, and concurrent lookup bound.
    pub fn new(source: S, limits: &AuthLimits) -> Self {
        Self {
            source,
            cache: CredentialCache::new(limits),
        }
    }

    cached_authenticator_methods!();

    pub(crate) async fn authenticate_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> Result<Identity, AuthError> {
        Ok(self.lookup_digest(project, digest).await?.value)
    }

    /// How long the session behind `digest` still proves its identity for
    /// `project` (`Authenticator::expires_in`).
    pub(crate) async fn expires_in_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> Result<Option<Duration>, AuthError> {
        let accepted = self.lookup_digest(project, digest).await?;
        self.cache.time_left(accepted.expires_at)
    }

    fn lookup_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> impl Future<Output = Result<Accepted<Identity>, AuthError>> + Send {
        self.cache
            .lookup(digest, project, async move |digest, now| {
                let active = self
                    .source
                    .find_active(digest.as_bytes(), project, now)
                    .await
                    .map_err(AuthError::Lookup)?;
                match active {
                    Some(session) => resolve_active(session, project),
                    None => Ok(None),
                }
            })
    }

    pub(crate) async fn reach_digest(
        &self,
        digest: SecretDigest,
    ) -> Result<ProjectReach, AuthError> {
        match self.authenticate_digest(None, digest).await {
            Ok(identity) => session_user(&identity).map(ProjectReach::Memberships),
            Err(AuthError::SessionNotFound) => Ok(ProjectReach::Nowhere),
            Err(failed @ (AuthError::Lookup(_) | AuthError::Clock(_) | AuthError::Busy)) => {
                Err(failed)
            }
        }
    }
}

/// Converts an active database session into a cached project-scoped identity.
/// A session is user-wide: where its user holds no membership it holds no
/// role (owner decisions F6), so the project refuses it what it refuses a
/// stranger; it never carries another project's role. The project's access
/// generation moves when a membership is added, so the cached identity is
/// read again then.
fn resolve_active(
    session: ActiveSession,
    project: Option<&ProjectId>,
) -> Result<Option<Credential<Identity>>, AuthError> {
    let of = SessionOf {
        id: session.session_id,
        user: session.user_id.clone(),
    };
    let identity = Identity::for_user(
        &session.user_id,
        session.name,
        session.email,
        project.and(session.role_name.as_deref()),
    )
    .map_err(AuthError::Lookup)?;
    Ok(Some(Credential {
        value: identity,
        expires_at: Some(session.expires_at),
        session: Some(of),
    }))
}

impl<S: SessionSource> Authenticator for SessionAuthenticator<S> {
    bearer_authenticator_methods!();

    /// An active session reaches the projects its user is a direct member
    /// of: the same session lookup as the global host's (one cache entry
    /// per token, never one per project).
    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        match credentials.digest() {
            Some(digest) => Box::pin(self.reach_digest(digest)),
            None => reached(Ok(ProjectReach::Nowhere)),
        }
    }

    fn access_generations(&self) -> Option<&AccessGenerations> {
        self.cache.generations.as_ref()
    }

    fn credential_cache(&self) -> CacheTally {
        self.cache.stats()
    }
}

/// The user id of a session identity (built from `sessions.user_id`).
fn session_user(identity: &Identity) -> Result<UserId, AuthError> {
    identity.session_user_id().cloned().ok_or_else(|| {
        AuthError::Lookup(StoreError::InvalidStoredValue {
            column: "sessions.user_id",
            value: String::new(),
            reason: "an active session has no user".to_owned(),
        })
    })
}

/// Name the adapter without formatting its rows, identities or digests.
impl<S: fmt::Debug> fmt::Debug for SessionAuthenticator<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionAuthenticator")
            .field("source", &std::any::type_name::<S>())
            .finish_non_exhaustive()
    }
}
