//! An open listener re-authorized when its project's access generation
//! moves (a membership or robot membership changed; decision
//! 2026-12-17-membership-revocation) or, for a session, when one of its
//! user's sessions stops authenticating (revoked, or the user disabled;
//! decision 2026-12-17-session-revocation). Its credentials are authenticated
//! again (the credential cache reads them again, since the project moved)
//! and compared with the identity it opened with:
//!
//! - the same identity: the stream goes on;
//! - another identity (a changed role, or a removed member's session,
//!   which stays signed in holding no role: owner decisions F6): the
//!   stream closes without an event, as for a listener that fell behind,
//!   so the client reconnects and resumes from its last event with its new
//!   access (a removed member's reconnect is a stranger's, served as
//!   anonymous: decision `2026-12-18-session-admission-fix`);
//! - refused credentials (a deleted token, a revoked session, a disabled
//!   user): one
//!   `channelError` with the 401 body the reconnect would get, then the
//!   end, so `@sanity/client` stops instead of retrying;
//! - a failed check, or a project the node stopped following (deleted):
//!   the stream closes without an event and the reconnect is checked.
//!
//! The first check runs as soon as the stream is polled: a change that
//! moved the generation between the request's authentication and the
//! subscription is not missed. The credentials are also checked again when
//! they expire (their session's or robot token's `expires_at`; decision
//! 2026-12-18-revocation-gaps): refused, the stream ends as above, and the
//! client reconnects with fresh credentials; still accepted (the expiry
//! moved), the next expiry is awaited. The generations are the ones the node's
//! authenticator caches credentials by (`Authenticator::access_generations`).
//! Listeners holding no role (anonymous, or a stranger served as
//! anonymous), and nodes whose authenticator follows none, are not
//! re-authorized (anonymous access is the dataset's, not a membership's).
//! Human review: auth (revocation), the end of a stream.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use http::HeaderMap;
use liberty_auth::{AccessChange, AccessChanges, AuthError, Authenticator, Credentials, Identity};
use liberty_core::ProjectId;
use tokio::time::Sleep;

use super::sse::{Event, Events};
use super::stream::failed;
use crate::error::ApiError;
use crate::extract::credentials;
use crate::state::AppState;

/// What re-authorizing one listener needs.
pub(in crate::routes) struct Reauthorize {
    auth: Arc<dyn Authenticator>,
    project: ProjectId,
    credentials: Credentials,
    opened: Identity,
    changes: AccessChanges,
    /// When the credentials expire (`None`: never).
    expiry: Option<Pin<Box<Sleep>>>,
    /// In-flight re-authorization future kept on `self` so `next_end()` is
    /// strictly cancel-safe inside `tokio::select!` and never drops a consumed
    /// `watch` notification or restarts `authenticate()` on every event.
    in_flight: Option<Pin<Box<dyn Future<Output = CheckOutcome> + Send>>>,
}

/// Outcome of one in-flight re-authorization or expiry check.
enum CheckOutcome {
    /// Keep open, optionally updating the credential expiry timer.
    Keep(ExpiryUpdate),
    /// End the stream or socket.
    End(ReauthEnd),
}

enum ExpiryUpdate {
    Unchanged,
    Set(Option<Duration>),
}

/// Why an open listener or presence socket lost its authorization.
#[derive(Debug)]
pub(in crate::routes) enum ReauthEnd {
    /// Credentials were revoked, expired, or no longer accepted.
    Refused(AuthError),
    /// The caller's role or identity changed in the project.
    Changed,
    /// The project is no longer followed by this node (e.g. deleted).
    Unfollowed,
    /// Re-authorization check failed transiently; close to force reconnect.
    Failed,
}

/// What a re-authorization decided.
enum Verdict {
    /// The listener keeps its access.
    Keep,
    /// The stream or socket must end.
    End(ReauthEnd),
}

impl Reauthorize {
    /// Follows `project` for a listener that `identity` opened with the
    /// `Authorization` of `headers`; `None` for a listener holding no role,
    /// on the global host, or on a node without access generations.
    pub(in crate::routes) async fn follow(
        state: &AppState,
        project: Option<&ProjectId>,
        headers: &HeaderMap,
        identity: &Identity,
    ) -> Result<Option<Self>, ApiError> {
        let credentials = credentials(headers)?;
        Self::follow_credentials(state, project, credentials, identity).await
    }

    /// Follows `project` for a stream or presence socket authenticated with
    /// `credentials` as `identity`; `None` when the identity holds no role,
    /// on the global host, or on a node without access generations.
    pub(in crate::routes) async fn follow_credentials(
        state: &AppState,
        project: Option<&ProjectId>,
        credentials: Credentials,
        identity: &Identity,
    ) -> Result<Option<Self>, ApiError> {
        let (Some(generations), Some(project)) = (state.auth.access_generations(), project) else {
            return Ok(None);
        };
        if !identity.holds_role() {
            return Ok(None);
        }
        let mut changes = generations.follow(project, identity).await?;
        changes.check_now();
        let left = state.auth.expires_in(Some(project), &credentials).await?;
        Ok(Some(Self {
            auth: Arc::clone(&state.auth),
            project: project.clone(),
            credentials,
            opened: identity.clone(),
            changes,
            expiry: left.map(expiry),
            in_flight: None,
        }))
    }

    /// Waits until an access generation change or credential expiry ends
    /// this caller's authorization (keeping open across no-op changes).
    ///
    /// Strictly cancel-safe: once a `watch` notification or expiry wake fires,
    /// its async check is stored in `self.in_flight` before any `.await` so a
    /// concurrent branch in `tokio::select!` can neither drop the notification
    /// nor restart the authenticator lookup.
    pub(in crate::routes) async fn next_end(&mut self) -> ReauthEnd {
        loop {
            if let Some(check) = self.in_flight.as_mut() {
                let outcome = check.await;
                self.in_flight = None;
                match outcome {
                    CheckOutcome::Keep(ExpiryUpdate::Unchanged) => continue,
                    CheckOutcome::Keep(ExpiryUpdate::Set(left)) => {
                        self.expiry = left.map(expiry);
                        continue;
                    }
                    CheckOutcome::End(reason) => return reason,
                }
            }
            tokio::select! {
                biased;
                change = self.changes.changed() => {
                    if change == AccessChange::Unfollowed {
                        tracing::info!(project = %self.project, "a listener's project is no longer followed: closed for it to reconnect");
                        return ReauthEnd::Unfollowed;
                    }
                    self.in_flight = Some(Box::pin(self.check_target().run(false)));
                }
                () = until(&mut self.expiry) => {
                    self.in_flight = Some(Box::pin(self.check_target().run(true)));
                }
            }
        }
    }

    fn check_target(&self) -> CheckTarget {
        CheckTarget {
            auth: Arc::clone(&self.auth),
            project: self.project.clone(),
            credentials: self.credentials.clone(),
            opened: self.opened.clone(),
        }
    }
}

struct CheckTarget {
    auth: Arc<dyn Authenticator>,
    project: ProjectId,
    credentials: Credentials,
    opened: Identity,
}

impl CheckTarget {
    async fn run(self, refresh_expiry: bool) -> CheckOutcome {
        match run_verdict(
            self.auth.as_ref(),
            &self.project,
            &self.credentials,
            &self.opened,
        )
        .await
        {
            Verdict::End(reason) => CheckOutcome::End(reason),
            Verdict::Keep if !refresh_expiry => CheckOutcome::Keep(ExpiryUpdate::Unchanged),
            Verdict::Keep => match self
                .auth
                .expires_in(Some(&self.project), &self.credentials)
                .await
            {
                Ok(left) => CheckOutcome::Keep(ExpiryUpdate::Set(left)),
                Err(refused @ AuthError::SessionNotFound) => {
                    tracing::info!(project = %self.project, "a listener's credentials expired: ended");
                    CheckOutcome::End(ReauthEnd::Refused(refused))
                }
                Err(error) => {
                    tracing::warn!(project = %self.project, %error, "re-reading a listener's expiry failed: closed for it to reconnect");
                    CheckOutcome::End(ReauthEnd::Failed)
                }
            },
        }
    }
}

async fn run_verdict(
    auth: &dyn Authenticator,
    project: &ProjectId,
    credentials: &Credentials,
    opened: &Identity,
) -> Verdict {
    match auth.authenticate(Some(project), credentials).await {
        Ok(identity) if &identity == opened => Verdict::Keep,
        Ok(_) => {
            tracing::info!(project = %project, "a listener's access changed: closed for it to resume with its new access");
            Verdict::End(ReauthEnd::Changed)
        }
        Err(refused @ AuthError::SessionNotFound) => {
            tracing::info!(project = %project, "a listener's credentials no longer hold: ended");
            Verdict::End(ReauthEnd::Refused(refused))
        }
        Err(error) => {
            tracing::warn!(project = %project, %error, "re-authorizing a listener failed: closed for it to reconnect");
            Verdict::End(ReauthEnd::Failed)
        }
    }
}

/// A timer that fires `left` from now (at least a millisecond, so an
/// expiry the clock has just reached is never a busy loop).
fn expiry(left: Duration) -> Pin<Box<Sleep>> {
    Box::pin(tokio::time::sleep(left.max(Duration::from_millis(1))))
}

/// Waits for `expiry`; never, without one.
async fn until(expiry: &mut Option<Pin<Box<Sleep>>>) {
    match expiry {
        Some(sleep) => sleep.await,
        None => std::future::pending().await,
    }
}

/// `events` while `watch` keeps the listener's access; an access change or
/// the credentials' expiry is checked before the next event is taken.
pub(super) fn revocable(events: Events, watch: Reauthorize) -> Events {
    stream::unfold(Some((events, watch)), |state| async move {
        let (mut events, mut watch) = state?;
        tokio::select! {
            biased;
            end = watch.next_end() => {
                let last: Option<Event> = match end {
                    ReauthEnd::Refused(refused) => failed(&ApiError::from(refused)),
                    ReauthEnd::Changed | ReauthEnd::Unfollowed | ReauthEnd::Failed => None,
                };
                last.map(|event| (event, None))
            }
            event = events.next() => event.map(|event| (event, Some((events, watch)))),
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

    use liberty_auth::{
        AccessGenerations, AuthFuture, GenerationSource, GenerationsFuture, LiveSessionsFuture,
        ProjectReach, ReachFuture, Role, User,
    };
    use liberty_core::AuthLimits;
    use liberty_store::AccessGeneration;
    use tokio::sync::{Notify, mpsc};

    use super::*;

    struct FakeGenSource(Arc<AtomicI64>);

    impl GenerationSource for FakeGenSource {
        fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a> {
            let value = AccessGeneration::new(self.0.load(Ordering::SeqCst));
            let rows = projects.iter().cloned().map(|p| (p, value)).collect();
            Box::pin(async move { Ok(rows) })
        }

        fn live_sessions<'a>(
            &'a self,
            _sessions: &'a [sqlx::types::Uuid],
        ) -> LiveSessionsFuture<'a> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[derive(Debug)]
    struct DelayedAuth {
        opened: Identity,
        revoked: AtomicBool,
        block: AtomicBool,
        calls: AtomicUsize,
        started: Notify,
        release: Notify,
    }

    impl DelayedAuth {
        fn new(opened: Identity) -> Self {
            Self {
                opened,
                revoked: AtomicBool::new(false),
                block: AtomicBool::new(false),
                calls: AtomicUsize::new(0),
                started: Notify::new(),
                release: Notify::new(),
            }
        }
    }

    impl Authenticator for DelayedAuth {
        fn authenticate<'a>(
            &'a self,
            _project: Option<&'a ProjectId>,
            _credentials: &'a Credentials,
        ) -> AuthFuture<'a> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.block.load(Ordering::SeqCst) {
                    let notified = self.release.notified();
                    self.started.notify_one();
                    notified.await;
                }
                if self.revoked.load(Ordering::SeqCst) {
                    Err(AuthError::SessionNotFound)
                } else {
                    Ok(self.opened.clone())
                }
            })
        }

        fn reach<'a>(&'a self, _credentials: &'a Credentials) -> ReachFuture<'a> {
            Box::pin(async { Ok(ProjectReach::Nowhere) })
        }
    }

    fn member_identity() -> Identity {
        Identity {
            user: Some(User::session(
                "u-alice".parse().unwrap(),
                "Alice",
                "alice@example.test",
            )),
            role: Role::Editor,
            role_names: Arc::default(),
        }
    }

    #[tokio::test]
    async fn next_end_is_cancel_safe_across_select_interruption() {
        let project: ProjectId = "p1".parse().unwrap();
        let opened = member_identity();
        let gen_counter = Arc::new(AtomicI64::new(1));
        let generations = AccessGenerations::new(
            FakeGenSource(Arc::clone(&gen_counter)),
            &AuthLimits::DEFAULT,
        );
        let changes = generations.follow(&project, &opened).await.unwrap();
        let auth = Arc::new(DelayedAuth::new(opened.clone()));

        let mut watch = Reauthorize {
            auth: Arc::clone(&auth) as Arc<dyn Authenticator>,
            project,
            credentials: Credentials::Bearer("tok".into()),
            opened,
            changes,
            expiry: None,
            in_flight: None,
        };

        // Bump generation while `authenticate` is blocked and revoked.
        auth.revoked.store(true, Ordering::SeqCst);
        auth.block.store(true, Ordering::SeqCst);
        gen_counter.store(2, Ordering::SeqCst);
        generations.revalidate().await.unwrap();

        let (tx, mut rx) = mpsc::channel::<()>(16);
        let auth_trigger = Arc::clone(&auth);
        let trigger = tokio::spawn(async move {
            auth_trigger.started.notified().await;
            tx.send(()).await.unwrap();
        });

        // Cancel `next_end()` via an incoming event AFTER `changes.changed()` resolved
        // and WHILE `authenticate()` is in flight.
        tokio::select! {
            biased;
            end = watch.next_end() => panic!("expected event cancellation before release, got {end:?}"),
            ev = rx.recv() => assert_eq!(ev, Some(())),
        }
        trigger.await.unwrap();

        // Release `authenticate()` and verify the revocation was NOT lost!
        auth.block.store(false, Ordering::SeqCst);
        auth.release.notify_waiters();
        let end = tokio::time::timeout(Duration::from_millis(250), watch.next_end())
            .await
            .expect("revocation notification was lost after select cancellation!");
        assert!(matches!(
            end,
            ReauthEnd::Refused(AuthError::SessionNotFound)
        ));
        assert_eq!(
            auth.calls.load(Ordering::SeqCst),
            1,
            "in-flight check should resume without restarting authenticate()"
        );
    }

    #[tokio::test]
    async fn initial_check_now_is_cancel_safe_across_select_interruption() {
        let project: ProjectId = "p1".parse().unwrap();
        let opened = member_identity();
        let generations = AccessGenerations::new(
            FakeGenSource(Arc::new(AtomicI64::new(1))),
            &AuthLimits::DEFAULT,
        );
        let mut changes = generations.follow(&project, &opened).await.unwrap();
        changes.check_now();

        let auth = Arc::new(DelayedAuth::new(opened.clone()));
        auth.revoked.store(true, Ordering::SeqCst);
        auth.block.store(true, Ordering::SeqCst);

        let mut watch = Reauthorize {
            auth: Arc::clone(&auth) as Arc<dyn Authenticator>,
            project,
            credentials: Credentials::Bearer("tok".into()),
            opened,
            changes,
            expiry: None,
            in_flight: None,
        };

        let (tx, mut rx) = mpsc::channel::<()>(16);
        let auth_trigger = Arc::clone(&auth);
        let trigger = tokio::spawn(async move {
            auth_trigger.started.notified().await;
            tx.send(()).await.unwrap();
        });

        tokio::select! {
            biased;
            end = watch.next_end() => panic!("expected event cancellation, got {end:?}"),
            ev = rx.recv() => assert_eq!(ev, Some(())),
        }
        trigger.await.unwrap();

        auth.block.store(false, Ordering::SeqCst);
        auth.release.notify_waiters();
        let end = tokio::time::timeout(Duration::from_millis(250), watch.next_end())
            .await
            .expect("initial check_now revocation was lost after select cancellation!");
        assert!(matches!(
            end,
            ReauthEnd::Refused(AuthError::SessionNotFound)
        ));
    }
}
