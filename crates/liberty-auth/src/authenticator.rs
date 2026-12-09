//! The authentication port: credentials + the addressed project →
//! identity.

use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use liberty_core::telemetry::CacheTally;
use liberty_core::{ClockError, ProjectId, RobotId};
use liberty_store::StoreError;

use crate::credentials::Credentials;
use crate::generations::AccessGenerations;
use crate::identity::Identity;
use crate::reach::{ProjectReach, ReachFuture};
use crate::secret::SecretDigest;

/// What [`Authenticator::authenticate`] returns: boxed, so the port stays
/// usable as `dyn Authenticator`. In-memory checks answer with a ready
/// future; the project-token authenticator may read the token table on a
/// cache miss.
pub type AuthFuture<'a> = Pin<Box<dyn Future<Output = Result<Identity, AuthError>> + Send + 'a>>;

/// What [`Authenticator::expires_in`] returns.
pub type ExpiryFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Duration>, AuthError>> + Send + 'a>>;

/// Decides who a request acts as.
///
/// **Security:** a token is bound to the project it was issued for.
/// `project` is the project the request resolved to (host name or
/// `X-Sanity-Project-ID` on the global host); `None` on the global host
/// without a project header. An implementation must reject a
/// project-bound token for any other project, and for `None` unless the
/// token is valid outside a project.
pub trait Authenticator: Send + Sync + std::fmt::Debug {
    /// The identity `credentials` prove for `project`.
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a>;

    /// Every project `credentials` are valid in, in one answer that agrees
    /// with [`Self::authenticate`] (see [`ProjectReach`]): listing projects
    /// never authenticates once per project.
    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a>;

    /// How much longer `credentials` prove an identity for `project` by
    /// themselves: the time left before their session's or robot token's
    /// `expires_at`, by the clock this authenticator judges it with
    /// (`None`: they never expire; [`AuthError::SessionNotFound`]: they
    /// prove none). An open listener ends then (decision
    /// 2026-12-18-revocation-gaps). Read as [`Self::authenticate`] reads
    /// (right after it, a cache hit). The default authenticates and knows
    /// no expiry.
    fn expires_in<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> ExpiryFuture<'a> {
        let authenticated = self.authenticate(project, credentials);
        Box::pin(async move { authenticated.await.map(|_| None) })
    }

    /// The project access generations this authenticator's cached
    /// credentials follow, if any: a listener it admitted follows them too
    /// and is re-authorized when its project's moves. The parts of one
    /// composition share one (the first part's is answered).
    fn access_generations(&self) -> Option<&AccessGenerations> {
        None
    }

    /// Drops every answer cached for robot `robot`, so its next request is
    /// checked against the store: called on this node right after its
    /// token is deleted or rotated. On other nodes (and in other
    /// processes) its project answers end within the access revalidation
    /// bound: deleting it deletes its memberships, and rotating it moves
    /// its projects' access generations (decision
    /// 2026-12-18-revocation-gaps); its global-host answers (which prove no
    /// role) live for at most [`AuthLimits::token_cache_ttl`]. An
    /// authenticator that caches no robot answer has nothing to drop.
    ///
    /// [`AuthLimits::token_cache_ttl`]: liberty_core::AuthLimits::token_cache_ttl
    fn forget_robot(&self, _robot: &RobotId) {}

    /// The lookups and evictions of the credentials this authenticator
    /// caches on this node, summed over the parts of one composition
    /// (exported as `liberty.cache.*` with `liberty.cache.name` =
    /// `credential`). An authenticator that caches nothing has none.
    fn credential_cache(&self) -> CacheTally {
        CacheTally::default()
    }
}

impl<T: Authenticator + ?Sized> Authenticator for Arc<T> {
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        (**self).authenticate(project, credentials)
    }

    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        (**self).reach(credentials)
    }

    fn expires_in<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> ExpiryFuture<'a> {
        (**self).expires_in(project, credentials)
    }

    fn access_generations(&self) -> Option<&AccessGenerations> {
        (**self).access_generations()
    }

    fn forget_robot(&self, robot: &RobotId) {
        (**self).forget_robot(robot);
    }

    fn credential_cache(&self) -> CacheTally {
        (**self).credential_cache()
    }
}

/// Why credentials were refused.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The token is unknown, expired or not valid for the project: 401
    /// with `SIO-401-ANF` (Studio logs out).
    #[error("Session not found")]
    SessionNotFound,
    /// The token table could not be read, so the token is neither accepted
    /// nor refused: the store's own answer (503 when it is unreachable or
    /// overloaded), never a 401 that would sign the client out.
    #[error("cannot look up the token")]
    Lookup(#[source] StoreError),
    /// The wall clock `expires_at` is compared with cannot be read, so the
    /// token is neither accepted nor refused: 500, never a 401.
    #[error("cannot read the wall clock")]
    Clock(#[from] ClockError),
    /// The read or wait bound was reached, or an in-flight answer lost
    /// its reservation during invalidation. Retry (503), never sign out.
    #[error("too many token lookups at once")]
    Busy,
}

/// The credential boundary for database readers. Only a fixed-size
/// digest enters the future, including when a second source must be tried.
pub(crate) fn bearer<'a, F>(
    credentials: &Credentials,
    lookup: impl FnOnce(SecretDigest) -> F,
) -> AuthFuture<'a>
where
    F: Future<Output = Result<Identity, AuthError>> + Send + 'a,
{
    match credentials.digest() {
        Some(digest) => Box::pin(lookup(digest)),
        None => answered(Ok(Identity::anonymous())),
    }
}

/// [`bearer`] for [`Authenticator::expires_in`]: anonymous credentials
/// never expire.
pub(crate) fn bearer_expiry<'a, F>(
    credentials: &Credentials,
    lookup: impl FnOnce(SecretDigest) -> F,
) -> ExpiryFuture<'a>
where
    F: Future<Output = Result<Option<Duration>, AuthError>> + Send + 'a,
{
    match credentials.digest() {
        Some(digest) => Box::pin(lookup(digest)),
        None => Box::pin(ready(Ok(None))),
    }
}

/// Generates the shared [`CredentialCache`](crate::cache::CredentialCache)
/// configuration and invalidation methods (`with_clock`, `with_generations`,
/// `with_wall_clock`, `invalidate`) on a cached bearer authenticator whose
/// cache field is `self.cache`.
macro_rules! cached_authenticator_methods {
    () => {
        /// Overrides the monotonic cache clock for deterministic TTL tests.
        #[doc(hidden)]
        #[must_use]
        pub fn with_clock(
            mut self,
            clock: impl Fn() -> std::time::Instant + Send + Sync + 'static,
        ) -> Self {
            self.cache.clock = Box::new(clock);
            self
        }

        /// Serves cached credentials only while `generations` finds them still
        /// current (for a project, its access generation has not moved since
        /// the lookup; for a session, it still authenticates), so a revocation
        /// or membership change reaches the next request once revalidated
        /// (without: only the time to live).
        #[must_use]
        pub fn with_generations(
            mut self,
            generations: crate::generations::AccessGenerations,
        ) -> Self {
            self.cache.generations = Some(generations);
            self
        }

        /// Overrides the wall clock used for `expires_at` checks in tests.
        #[doc(hidden)]
        #[must_use]
        pub fn with_wall_clock(
            mut self,
            clock: impl Fn() -> liberty_core::Timestamp + Send + Sync + 'static,
        ) -> Self {
            self.cache.wall = Box::new(move || clock().to_offset_date_time());
            self
        }

        /// Evicts every cached entry for the credential with SHA-256 digest
        /// `token_sha256` (e.g., immediately upon logout, rotation or revocation).
        pub fn invalidate(&self, token_sha256: &[u8; 32]) {
            self.cache.invalidate(token_sha256);
        }
    };
}
pub(crate) use cached_authenticator_methods;

/// Generates the shared [`Authenticator::authenticate`] and
/// [`Authenticator::expires_in`] forwarding methods for a digest-backed
/// bearer authenticator that defines `authenticate_digest` and
/// `expires_in_digest`.
macro_rules! bearer_authenticator_methods {
    () => {
        fn authenticate<'a>(
            &'a self,
            project: Option<&'a liberty_core::ProjectId>,
            credentials: &'a crate::credentials::Credentials,
        ) -> crate::authenticator::AuthFuture<'a> {
            crate::authenticator::bearer(credentials, |digest| {
                self.authenticate_digest(project, digest)
            })
        }

        fn expires_in<'a>(
            &'a self,
            project: Option<&'a liberty_core::ProjectId>,
            credentials: &'a crate::credentials::Credentials,
        ) -> crate::authenticator::ExpiryFuture<'a> {
            crate::authenticator::bearer_expiry(credentials, |digest| {
                self.expires_in_digest(project, digest)
            })
        }
    };
}
pub(crate) use bearer_authenticator_methods;

/// A ready [`AuthFuture`], for authenticators that need no I/O.
pub(crate) fn answered<'a>(outcome: Result<Identity, AuthError>) -> AuthFuture<'a> {
    Box::pin(ready(outcome))
}

/// A ready [`ReachFuture`], for authenticators that need no I/O.
pub(crate) fn reached<'a>(outcome: Result<ProjectReach, AuthError>) -> ReachFuture<'a> {
    Box::pin(ready(outcome))
}

/// The authenticator of a server with no tokens configured: anonymous
/// requests pass as anonymous, every token is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTokens;

impl Authenticator for NoTokens {
    fn authenticate<'a>(
        &'a self,
        _project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        answered(match credentials {
            Credentials::Anonymous => Ok(Identity::anonymous()),
            Credentials::Bearer(_) => Err(AuthError::SessionNotFound),
        })
    }

    fn reach<'a>(&'a self, _credentials: &'a Credentials) -> ReachFuture<'a> {
        reached(Ok(ProjectReach::Nowhere))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_tokens_refuses_every_token() {
        let project: ProjectId = "p1".parse().unwrap();
        assert_eq!(
            NoTokens
                .authenticate(Some(&project), &Credentials::Anonymous)
                .await
                .unwrap(),
            Identity::anonymous()
        );
        let refused = NoTokens
            .authenticate(None, &Credentials::Bearer("t".into()))
            .await;
        assert!(matches!(refused, Err(AuthError::SessionNotFound)));
    }
}
