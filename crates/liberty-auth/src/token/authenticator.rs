//! [`TokenAuthenticator`]: robot-backed API tokens from a [`TokenSource`],
//! behind a short-lived cache, with the dev token (when configured) checked
//! first.
//!
//! **Security (human review):** a robot token proves its effective role only on
//! projects it holds a direct membership in or whose organization it
//! administers. On any other project, on the global host without a matching
//! `X-Sanity-Project-ID`, or once `expires_at <= now`, it answers
//! `SessionNotFound` (401 `SIO-401-ANF`). Expiry is enforced on every cache hit
//! against the wall clock, so an expired robot never authenticates even while
//! cached. The token text is hashed once and only the digest is looked up and
//! cached (see `secret.rs`). Lookups that miss the cache run at most
//! [`AuthLimits::token_lookups`] at once; past that the answer is
//! [`AuthError::Busy`] (503). A deleted or rotated robot's project answers
//! end within the access revalidation bound on every node (both move its
//! projects' access generations), and on the node that deleted or rotated
//! it at once (`Authenticator::forget_robot`; also [`Self::invalidate`] by
//! digest).
//! A failed lookup is [`AuthError::Lookup`], never a refusal.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use liberty_core::telemetry::CacheTally;
use liberty_core::{AuthLimits, ProjectId, RobotId};
use liberty_store::{StoreError, StoredToken};

use super::identity::robot_identity;
use super::source::TokenSource;
use crate::authenticator::{
    AuthError, Authenticator, bearer_authenticator_methods, cached_authenticator_methods, reached,
};
use crate::cache::{Accepted, Credential, CredentialCache};
use crate::credentials::Credentials;
use crate::dev::DevTokenAuthenticator;
use crate::generations::AccessGenerations;
use crate::identity::Identity;
use crate::reach::{ProjectReach, ReachFuture};
use crate::secret::SecretDigest;
use crate::sync::lock;

/// A stored robot as cached for one project: its id (for `last_used_at`), the
/// identity it proves there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownToken {
    id: RobotId,
    identity: Identity,
}

/// Authenticates robot API tokens read through `S`, and the dev token.
pub struct TokenAuthenticator<S> {
    source: S,
    dev: Option<DevTokenAuthenticator>,
    cache: CredentialCache<KnownToken>,
    /// Robots used since the last [`TokenAuthenticator::flush_last_used`].
    used: Mutex<HashSet<RobotId>>,
}

impl<S: TokenSource> TokenAuthenticator<S> {
    /// Robot tokens of `source`, each lookup cached as `limits` says.
    pub fn new(source: S, limits: &AuthLimits) -> Self {
        Self {
            source,
            dev: None,
            cache: CredentialCache::new(limits),
            used: Mutex::new(HashSet::new()),
        }
    }

    /// Also accepts the dev token, checked in memory before any lookup.
    #[must_use]
    pub fn with_dev_token(mut self, dev: DevTokenAuthenticator) -> Self {
        self.dev = Some(dev);
        self
    }

    cached_authenticator_methods!();

    /// Evicts every cached entry of robot `robot`, whatever its token's
    /// digest and project: its token was deleted or replaced. A lookup in
    /// flight answers its own caller but caches nothing.
    pub fn forget_robot(&self, robot: &RobotId) {
        self.cache.forget_where(|known| known.id == *robot);
    }

    /// Writes `last_used_at` for every robot used since the last call, in one
    /// statement, and returns how many. On failure the ids are kept for the
    /// next call and the store's error is returned.
    pub async fn flush_last_used(&self) -> Result<usize, StoreError> {
        let ids: Vec<RobotId> = lock(&self.used).drain().collect();
        if ids.is_empty() {
            return Ok(0);
        }
        match self.source.touch(&ids).await {
            Ok(()) => Ok(ids.len()),
            Err(error) => {
                lock(&self.used).extend(ids);
                Err(error)
            }
        }
    }

    /// An exact dev match is final, even outside its project allowlist.
    pub(crate) async fn authenticate_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> Result<Identity, AuthError> {
        if let Some(answer) = self.dev.as_ref().and_then(|dev| dev.check(project, digest)) {
            return answer;
        }
        let known = self.lookup_digest(project, digest).await?.value;
        lock(&self.used).insert(known.id);
        Ok(known.identity)
    }

    /// How long the token behind `digest` still proves its identity for
    /// `project` (`Authenticator::expires_in`; the dev token never
    /// expires). Not a use of the token.
    pub(crate) async fn expires_in_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> Result<Option<Duration>, AuthError> {
        if let Some(answer) = self.dev.as_ref().and_then(|dev| dev.check(project, digest)) {
            return answer.map(|_| None);
        }
        let known = self.lookup_digest(project, digest).await?;
        self.cache.time_left(known.expires_at)
    }

    /// The robot token behind `digest`, valid for `project` only.
    async fn lookup_digest(
        &self,
        project: Option<&ProjectId>,
        digest: SecretDigest,
    ) -> Result<Accepted<KnownToken>, AuthError> {
        let Some(project) = project else {
            return Err(AuthError::SessionNotFound);
        };
        self.cache
            .lookup(digest, Some(project), async move |digest, now| {
                let stored = self
                    .source
                    .find(digest.as_bytes(), project, now)
                    .await
                    .map_err(AuthError::Lookup)?;
                match stored {
                    Some(token) if token.project == *project => known_token(token),
                    Some(_) | None => Ok(None),
                }
            })
            .await
    }

    pub(crate) fn reach_digest(&self, digest: SecretDigest) -> ProjectReach {
        self.dev
            .as_ref()
            .and_then(|dev| dev.reach_of(digest))
            .unwrap_or(ProjectReach::Nowhere)
    }
}

/// The identity a stored robot proves on a project: a robot-prefixed user with
/// every effective role held on the project. An unknown role name is a
/// lookup error, never a silent refusal.
fn known_token(stored: StoredToken) -> Result<Option<Credential<KnownToken>>, AuthError> {
    if stored.roles.is_empty() {
        return Ok(None);
    }
    let identity = robot_identity(&stored.id, stored.label, &stored.roles)?;
    Ok(Some(Credential {
        value: KnownToken {
            id: stored.id,
            identity,
        },
        expires_at: stored.expires_at,
        session: None,
    }))
}

impl<S: TokenSource> Authenticator for TokenAuthenticator<S> {
    bearer_authenticator_methods!();

    /// The dev token's configured projects; a robot token reaches no
    /// project without naming it (no lookup).
    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        let reach = if self.dev.is_some() {
            credentials
                .digest()
                .map_or(ProjectReach::Nowhere, |digest| self.reach_digest(digest))
        } else {
            ProjectReach::Nowhere
        };
        reached(Ok(reach))
    }

    fn access_generations(&self) -> Option<&AccessGenerations> {
        self.cache.generations.as_ref()
    }

    fn forget_robot(&self, robot: &RobotId) {
        TokenAuthenticator::forget_robot(self, robot);
    }

    fn credential_cache(&self) -> CacheTally {
        self.cache.stats()
    }
}

/// Name the adapter without formatting its rows, identities or digests.
impl<S: std::fmt::Debug> std::fmt::Debug for TokenAuthenticator<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenAuthenticator")
            .field("source", &std::any::type_name::<S>())
            .field("dev_configured", &self.dev.is_some())
            .finish_non_exhaustive()
    }
}
