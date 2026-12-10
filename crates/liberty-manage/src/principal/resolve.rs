//! Principal and membership resolution for management requests (task MF2):
//! turns presented [`Credentials`] into an unforgeable [`Authenticated`] proof
//! and resolves the principal's [`Memberships`] (project memberships,
//! organization memberships, and `instance_admin` standing) once per request.
//! Human review: auth.

use std::fmt;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use liberty_auth::{
    AccessTokenVerifier, BoundedLookupError, BoundedLookups, Credentials, TokenDenied, token_sha256,
};
use liberty_core::{AuthLimits, Clock, ClockError, Timestamp};
use liberty_store::{Store, StoreError, SystemClock};

use crate::error::Error;
use crate::policy::Memberships;
use crate::principal::credential::{Authenticated, Presented};
use crate::principal::identity::Principal;
use crate::principal::store_adapter::{StoreCredentialSource, StoreMembershipSource};
use crate::service::{CallContext, ClientKey, MembershipSource, RequestId};

/// Why a management caller's credentials could not be resolved.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    /// Credentials were missing, unknown, revoked, expired, or disabled.
    /// Always maps to HTTP 401 without revealing why.
    #[error("unauthenticated")]
    Unauthenticated,
    /// The credential or current standing does not grant this scope.
    #[error("insufficient scope")]
    InsufficientScope,
    /// `AuthLimits::token_lookups` reached: answer 503 and retry shortly.
    #[error("too many credential lookups at once; retry shortly")]
    Busy,
    /// The credential store could not be read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The wall clock expiry is compared with cannot be read.
    #[error(transparent)]
    Clock(#[from] ClockError),
    /// Resolving the principal's memberships failed.
    #[error(transparent)]
    Memberships(#[from] Error),
}

impl From<BoundedLookupError<StoreError>> for ResolveError {
    fn from(error: BoundedLookupError<StoreError>) -> Self {
        match error {
            BoundedLookupError::Busy => Self::Busy,
            BoundedLookupError::Source(error) => Self::Store(error),
        }
    }
}

/// Port that maps a bearer token's 32-byte SHA-256 digest at `now` to the
/// [`Principal`] it authenticates (active session of an enabled user, or
/// unexpired robot) and the project a bound session acts on ([`Presented`]).
pub trait CredentialSource: Send + Sync {
    /// Resolves `sha256` at `now`, returning `None` when unknown, revoked, or
    /// expired.
    fn authenticate_digest<'a>(
        &'a self,
        sha256: &'a [u8; 32],
        now: Timestamp,
    ) -> BoxFuture<'a, std::result::Result<Option<Presented>, StoreError>>;
}

/// The result of resolving a management request's caller once: its unforgeable
/// [`Authenticated`] proof and its [`Memberships`] loaded in that same step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCaller {
    authenticated: Authenticated,
    memberships: Memberships,
    /// True only for a synthetic dev-token identity (`AuthPrincipal::Dev`),
    /// which has no rows in `public.memberships`.
    synthetic_dev: bool,
}

impl ResolvedCaller {
    pub(super) const fn new(authenticated: Authenticated, memberships: Memberships) -> Self {
        Self {
            authenticated,
            memberships,
            synthetic_dev: false,
        }
    }

    pub(super) const fn new_dev(authenticated: Authenticated, memberships: Memberships) -> Self {
        Self {
            authenticated,
            memberships,
            synthetic_dev: true,
        }
    }

    /// The unforgeable principal proof.
    pub const fn authenticated(&self) -> &Authenticated {
        &self.authenticated
    }

    /// The resolved principal (`User` or `Robot`).
    pub const fn principal(&self) -> &Principal {
        self.authenticated.principal()
    }

    /// The memberships loaded once for this request.
    pub const fn memberships(&self) -> &Memberships {
        &self.memberships
    }

    /// Whether the principal holds instance-administrator standing.
    pub const fn is_instance_admin(&self) -> bool {
        self.memberships.instance_admin
    }

    pub(super) fn into_console_context(
        self,
        client: ClientKey,
    ) -> Result<CallContext, ResolveError> {
        if !self.memberships.has_standing() {
            return Err(ResolveError::InsufficientScope);
        }
        Ok(CallContext::console_resolved(
            self.authenticated,
            self.memberships,
            client,
        ))
    }

    /// Builds an HTTP [`CallContext`] carrying the already-resolved
    /// memberships so [`Service`](crate::Service) does not re-query the
    /// membership source for this request.
    pub fn into_http_context(self, request_id: RequestId, client: ClientKey) -> CallContext {
        CallContext::http_resolved(
            self.authenticated,
            self.memberships,
            self.synthetic_dev,
            request_id,
            client,
        )
    }

    /// Builds an MCP [`CallContext`] carrying the already-resolved memberships
    /// for one MCP call.
    pub fn into_mcp_context(self, request_id: RequestId, client: ClientKey) -> CallContext {
        CallContext::mcp_resolved(self.authenticated, self.memberships, request_id, client)
    }
}

/// Resolves presented [`Credentials`] into an [`Authenticated`] principal and
/// (via [`resolve`](Self::resolve)) its [`Memberships`] once per request.
///
/// Build one long-lived resolver per process and share it: its refusal
/// cache and lookup bound are per resolver, so one built per request bounds
/// nothing. Every read takes a lookup slot, a found token's too (found
/// principals are never cached, so revocation is immediate); so a holder of
/// a valid token can keep the `token_lookups` slots busy and make other
/// callers answer [`ResolveError::Busy`] until the management rate limiter,
/// which runs after authentication, slows it. Bounded, never unbounded.
pub struct PrincipalResolver {
    credentials: Arc<dyn CredentialSource>,
    lookups: BoundedLookups,
    memberships: Arc<dyn MembershipSource>,
    wall_clock: Box<dyn Clock>,
}

impl PrincipalResolver {
    /// Builds a resolver over the given credential and membership ports,
    /// its credential reads bounded by `limits` (`token_cache_ttl`,
    /// `token_cache_misses`, `token_lookups`).
    pub fn new(
        credentials: Arc<dyn CredentialSource>,
        memberships: Arc<dyn MembershipSource>,
        limits: &AuthLimits,
    ) -> Self {
        Self {
            credentials,
            lookups: BoundedLookups::new(limits),
            memberships,
            wall_clock: Box::new(SystemClock),
        }
    }

    /// Builds a resolver backed directly by [`Store`], bounded by `limits`.
    pub fn for_store(store: Store, limits: &AuthLimits) -> Self {
        Self::new(
            Arc::new(StoreCredentialSource::new(store.clone())),
            Arc::new(StoreMembershipSource::new(store)),
            limits,
        )
    }

    /// Overrides the wall clock used for token/session expiry checks in tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_wall_clock(
        mut self,
        clock: impl Fn() -> Timestamp + Send + Sync + 'static,
    ) -> Self {
        self.wall_clock = Box::new(move || clock().to_offset_date_time());
        self
    }

    /// Authenticates `credentials` into an unforgeable [`Authenticated`] proof
    /// without preloading memberships (used for long-lived MCP sessions where
    /// memberships must be re-read per tool call).
    ///
    /// # Errors
    /// `Unauthenticated` for missing/refused credentials (refusals cached for
    /// `token_cache_ttl`), `Busy` at the lookup bound, or `Store` on I/O failure.
    pub async fn authenticate(
        &self,
        credentials: &Credentials,
    ) -> std::result::Result<Authenticated, ResolveError> {
        let Credentials::Bearer(token) = credentials else {
            return Err(ResolveError::Unauthenticated);
        };
        self.authenticate_digest(token_sha256(token)).await
    }

    pub(super) async fn authenticate_digest(
        &self,
        digest: [u8; 32],
    ) -> Result<Authenticated, ResolveError> {
        let now = self.wall_clock.timestamp()?;
        let presented = self
            .lookups
            .lookup(&digest, || {
                self.credentials.authenticate_digest(&digest, now)
            })
            .await?
            .ok_or(ResolveError::Unauthenticated)?;
        Ok(Authenticated::presented(presented))
    }

    /// Authenticates `credentials` and loads the principal's [`Memberships`]
    /// once for the request.
    pub async fn resolve(
        &self,
        credentials: &Credentials,
    ) -> std::result::Result<ResolvedCaller, ResolveError> {
        let authenticated = self.authenticate(credentials).await?;
        self.load(authenticated).await
    }

    /// Check a resource-bound access token and reload its linked user and grants.
    /// A valid signature alone never establishes a local principal.
    pub async fn resolve_oauth(
        &self,
        store: &Store,
        verifier: &AccessTokenVerifier,
        token: &str,
    ) -> Result<ResolvedCaller, ResolveError> {
        let authenticated = self
            .lookups
            .lookup(&token_sha256(token), || async {
                let (identity, grant) = match verifier.verify(token) {
                    Ok(access) => {
                        let policy = access.content_policy();
                        let (id, project) = access.into_parts();
                        (id, project.zip(policy))
                    }
                    Err(TokenDenied::InvalidToken) => return Ok(None),
                    Err(TokenDenied::InsufficientScope) => {
                        return Err(ResolveError::InsufficientScope);
                    }
                };
                let user = store.access().users().active_by_identity(&identity).await?;
                Ok(user.map(|user| Authenticated::linked(Principal::User(user), grant)))
            })
            .await
            .map_err(|error| match error {
                BoundedLookupError::Busy => ResolveError::Busy,
                BoundedLookupError::Source(error) => error,
            })?
            .ok_or(ResolveError::Unauthenticated)?;
        self.load(authenticated).await
    }

    pub(super) async fn load(
        &self,
        authenticated: Authenticated,
    ) -> Result<ResolvedCaller, ResolveError> {
        let memberships = self
            .memberships
            .effective(authenticated.principal())
            .await?;
        Ok(ResolvedCaller::new(authenticated, memberships))
    }
}

impl fmt::Debug for PrincipalResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrincipalResolver").finish_non_exhaustive()
    }
}
