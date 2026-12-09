//! [`AnyOf`] and [`DataPlane`] share one fallback policy. Try the
//! second authenticator only on
//! [`AuthError::SessionNotFound`] and propagate lookup/capacity failures
//! immediately. [`data_plane`] is the one home of the composition `serve`
//! runs (sessions, then robot tokens with the dev token inside). Human
//! review: auth.

use std::future::ready;
use std::sync::Arc;

use liberty_core::telemetry::CacheTally;
use liberty_core::{ProjectId, RobotId};

use crate::authenticator::{
    AuthError, AuthFuture, Authenticator, ExpiryFuture, answered, bearer, bearer_expiry, reached,
};
use crate::credentials::Credentials;
use crate::generations::AccessGenerations;
use crate::identity::Identity;
use crate::reach::{ProjectReach, ReachFuture};
use crate::session::{SessionAuthenticator, SessionSource};
use crate::token::{TokenAuthenticator, TokenSource};

/// Composes two [`Authenticator`]s: tries `first`, and only when `first`
/// answers [`AuthError::SessionNotFound`] falls back to `second`. Store
/// lookup errors ([`AuthError::Lookup`]) and capacity refusals
/// ([`AuthError::Busy`]) propagate immediately without consulting `second`.
#[derive(Debug, Clone)]
pub struct AnyOf<A, B> {
    first: A,
    second: B,
}

impl<A, B> AnyOf<A, B> {
    /// Composes `first` followed by `second`.
    pub fn new(first: A, second: B) -> Self {
        Self { first, second }
    }
}

/// Start the fallback only on a definitive refusal. Saturation and
/// failed reads must propagate, even when the next source has a hit. The
/// same policy answers who credentials prove and when they expire.
async fn authenticate_or<C: Copy, T>(
    credential: C,
    first: impl AsyncFnOnce(C) -> Result<T, AuthError>,
    second: impl AsyncFnOnce(C) -> Result<T, AuthError>,
) -> Result<T, AuthError> {
    match first(credential).await {
        Err(AuthError::SessionNotFound) => second(credential).await,
        other => other,
    }
}

async fn reach_or<C: Copy>(
    credential: C,
    first: impl AsyncFnOnce(C) -> Result<ProjectReach, AuthError>,
    second: impl AsyncFnOnce(C) -> Result<ProjectReach, AuthError>,
) -> Result<ProjectReach, AuthError> {
    match first(credential).await? {
        ProjectReach::Nowhere => second(credential).await,
        reached => Ok(reached),
    }
}

impl<A, B> Authenticator for AnyOf<A, B>
where
    A: Authenticator,
    B: Authenticator,
{
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        if matches!(credentials, Credentials::Anonymous) {
            return answered(Ok(Identity::anonymous()));
        }
        Box::pin(authenticate_or(
            credentials,
            move |credentials| self.first.authenticate(project, credentials),
            move |credentials| self.second.authenticate(project, credentials),
        ))
    }

    /// The expiry of the part that accepts `credentials` (the fallback of
    /// `authenticate`).
    fn expires_in<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> ExpiryFuture<'a> {
        if matches!(credentials, Credentials::Anonymous) {
            return Box::pin(ready(Ok(None)));
        }
        Box::pin(authenticate_or(
            credentials,
            move |credentials| self.first.expires_in(project, credentials),
            move |credentials| self.second.expires_in(project, credentials),
        ))
    }

    /// `first`'s reach, or `second`'s when `first` reaches
    /// [`ProjectReach::Nowhere`] (the fallback of `authenticate`).
    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        if matches!(credentials, Credentials::Anonymous) {
            return reached(Ok(ProjectReach::Nowhere));
        }
        Box::pin(reach_or(
            credentials,
            move |credentials| self.first.reach(credentials),
            move |credentials| self.second.reach(credentials),
        ))
    }

    fn access_generations(&self) -> Option<&AccessGenerations> {
        self.first
            .access_generations()
            .or_else(|| self.second.access_generations())
    }

    fn forget_robot(&self, robot: &RobotId) {
        self.first.forget_robot(robot);
        self.second.forget_robot(robot);
    }

    fn credential_cache(&self) -> CacheTally {
        self.first.credential_cache() + self.second.credential_cache()
    }
}

/// The data plane's authenticator: [`SessionAuthenticator`], falling back
/// to [`TokenAuthenticator`] only on `SessionNotFound` (or, for
/// [`reach`](crate::Authenticator::reach), on `ProjectReach::Nowhere`).
///
/// The two readers share the computed bearer digest. Their cache keys,
/// invalidation, TTLs and lookup limits stay independent per source.
#[derive(Debug)]
pub struct DataPlane<S, T> {
    sessions: Arc<SessionAuthenticator<S>>,
    tokens: Arc<TokenAuthenticator<T>>,
}

impl<S, T> DataPlane<S, T> {
    /// Share the readers without requiring their underlying sources to clone.
    pub fn new(sessions: Arc<SessionAuthenticator<S>>, tokens: Arc<TokenAuthenticator<T>>) -> Self {
        Self { sessions, tokens }
    }
}

impl<S, T> Clone for DataPlane<S, T> {
    fn clone(&self) -> Self {
        Self::new(Arc::clone(&self.sessions), Arc::clone(&self.tokens))
    }
}

impl<S: SessionSource, T: TokenSource> Authenticator for DataPlane<S, T> {
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        bearer(credentials, |digest| {
            authenticate_or(
                digest,
                move |digest| self.sessions.authenticate_digest(project, digest),
                move |digest| self.tokens.authenticate_digest(project, digest),
            )
        })
    }

    fn expires_in<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> ExpiryFuture<'a> {
        bearer_expiry(credentials, |digest| {
            authenticate_or(
                digest,
                move |digest| self.sessions.expires_in_digest(project, digest),
                move |digest| self.tokens.expires_in_digest(project, digest),
            )
        })
    }

    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        let Some(digest) = credentials.digest() else {
            return reached(Ok(ProjectReach::Nowhere));
        };
        Box::pin(reach_or(
            digest,
            move |digest| self.sessions.reach_digest(digest),
            move |digest| ready(Ok(self.tokens.reach_digest(digest))),
        ))
    }

    fn access_generations(&self) -> Option<&AccessGenerations> {
        self.sessions
            .access_generations()
            .or_else(|| self.tokens.access_generations())
    }

    /// Sessions cache no robot answer; the token reader does.
    fn forget_robot(&self, robot: &RobotId) {
        self.tokens.forget_robot(robot);
    }

    fn credential_cache(&self) -> CacheTally {
        self.sessions.credential_cache() + self.tokens.credential_cache()
    }
}

/// Composes `sessions` and `tokens` as the data plane runs them; both stay
/// shared, so the caller keeps its handles (password login invalidates
/// sessions, the server flushes token use).
pub fn data_plane<S: SessionSource, T: TokenSource>(
    sessions: &Arc<SessionAuthenticator<S>>,
    tokens: &Arc<TokenAuthenticator<T>>,
) -> DataPlane<S, T> {
    DataPlane::new(Arc::clone(sessions), Arc::clone(tokens))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use liberty_store::StoreError;

    use super::*;
    use crate::identity::User;
    use crate::role::Role;

    #[derive(Debug)]
    struct Stub {
        calls: Arc<AtomicUsize>,
        outcome: fn() -> Result<Identity, AuthError>,
    }

    impl Stub {
        fn new(outcome: fn() -> Result<Identity, AuthError>) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    calls: Arc::clone(&calls),
                    outcome,
                },
                calls,
            )
        }
    }

    impl Authenticator for Stub {
        fn authenticate<'a>(
            &'a self,
            _project: Option<&'a ProjectId>,
            _credentials: &'a Credentials,
        ) -> AuthFuture<'a> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            answered((self.outcome)())
        }

        /// What `authenticate` would answer, as a reach: a refusal is
        /// [`ProjectReach::Nowhere`].
        fn reach<'a>(&'a self, _credentials: &'a Credentials) -> ReachFuture<'a> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            reached(match (self.outcome)() {
                Ok(identity) => Ok(ProjectReach::Listed {
                    projects: std::collections::BTreeSet::new(),
                    identity,
                }),
                Err(AuthError::SessionNotFound) => Ok(ProjectReach::Nowhere),
                Err(failed) => Err(failed),
            })
        }
    }

    fn listed_as(reach: ProjectReach) -> Role {
        match reach {
            ProjectReach::Listed { identity, .. } => identity.role,
            other => panic!("expected a listed reach, got {other:?}"),
        }
    }

    fn editor_identity() -> Identity {
        Identity {
            user: Some(User::dev("u1", "U", "u@example.test", "password")),
            role: Role::Editor,
            role_names: [].into(),
        }
    }

    fn admin_identity() -> Identity {
        Identity {
            user: Some(User::dev("u2", "A", "a@example.test", "token")),
            role: Role::Administrator,
            role_names: [].into(),
        }
    }

    #[tokio::test]
    async fn first_match_short_circuits_second() {
        let (first, first_calls) = Stub::new(|| Ok(editor_identity()));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let auth = AnyOf::new(first, second);
        let id = auth
            .authenticate(None, &Credentials::Bearer("t".into()))
            .await
            .unwrap();
        assert_eq!(id.role, Role::Editor);
        assert_eq!(first_calls.load(Ordering::Relaxed), 1);
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn session_not_found_falls_back_to_second() {
        let (first, first_calls) = Stub::new(|| Err(AuthError::SessionNotFound));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let auth = AnyOf::new(first, second);
        let id = auth
            .authenticate(None, &Credentials::Bearer("t".into()))
            .await
            .unwrap();
        assert_eq!(id.role, Role::Administrator);
        assert_eq!(first_calls.load(Ordering::Relaxed), 1);
        assert_eq!(second_calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn lookup_and_busy_propagate_without_calling_second() {
        let (busy_first, _) = Stub::new(|| Err(AuthError::Busy));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let err = AnyOf::new(busy_first, second)
            .authenticate(None, &Credentials::Bearer("t".into()))
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::Busy));
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);

        let (lookup_first, _) = Stub::new(|| Err(AuthError::Lookup(StoreError::ProjectNotFound)));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let err = AnyOf::new(lookup_first, second)
            .authenticate(None, &Credentials::Bearer("t".into()))
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::Lookup(_)));
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn anonymous_short_circuits_without_calling_either_authenticator() {
        let (first, first_calls) = Stub::new(|| Err(AuthError::Busy));
        let (second, second_calls) = Stub::new(|| Err(AuthError::Busy));
        let id = AnyOf::new(first, second)
            .authenticate(None, &Credentials::Anonymous)
            .await
            .unwrap();
        assert_eq!(id, Identity::anonymous());
        assert_eq!(first_calls.load(Ordering::Relaxed), 0);
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn reach_falls_back_only_on_nowhere() {
        let bearer = Credentials::Bearer("t".into());
        let (first, _) = Stub::new(|| Ok(editor_identity()));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let reach = AnyOf::new(first, second).reach(&bearer).await.unwrap();
        assert_eq!(listed_as(reach), Role::Editor);
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);

        let (first, _) = Stub::new(|| Err(AuthError::SessionNotFound));
        let (second, _) = Stub::new(|| Ok(admin_identity()));
        let reach = AnyOf::new(first, second).reach(&bearer).await.unwrap();
        assert_eq!(listed_as(reach), Role::Administrator);

        let (first, _) = Stub::new(|| Err(AuthError::Busy));
        let (second, second_calls) = Stub::new(|| Ok(admin_identity()));
        let failed = AnyOf::new(first, second).reach(&bearer).await;
        assert!(matches!(failed, Err(AuthError::Busy)));
        assert_eq!(second_calls.load(Ordering::Relaxed), 0);

        let (first, first_calls) = Stub::new(|| Err(AuthError::Busy));
        let (second, _) = Stub::new(|| Err(AuthError::Busy));
        let auth = AnyOf::new(first, second);
        let anonymous = auth.reach(&Credentials::Anonymous).await.unwrap();
        assert_eq!(anonymous, ProjectReach::Nowhere);
        assert_eq!(first_calls.load(Ordering::Relaxed), 0);
    }
}
