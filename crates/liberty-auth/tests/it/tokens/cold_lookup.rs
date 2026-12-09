//! Poll each client exactly once while its table lookup is suspended. No
//! scheduling assumptions or sleeps. Check both layers of the real data plane.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use liberty_auth::{
    AuthError, Authenticator, Role, SessionAuthenticator, SessionSource, TokenAuthenticator,
    TokenSource, data_plane, token_sha256,
};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp};
use liberty_store::{ActiveSession, StoreError, StoredToken};
use tokio::sync::Semaphore;

use super::{TOKEN, Table, bearer, leak, project, refused};

#[derive(Clone, Debug)]
struct Paused {
    tokens: &'static Table,
    sessions: Arc<AtomicUsize>,
    release: Arc<Semaphore>,
}

impl Paused {
    fn new(tokens: Table) -> Self {
        Self {
            tokens: leak(tokens),
            sessions: Arc::default(),
            release: Arc::new(Semaphore::new(0)),
        }
    }

    async fn pause(&self) {
        self.release.acquire().await.unwrap().forget();
    }
}

impl TokenSource for Paused {
    async fn find(
        &self,
        digest: &[u8; 32],
        project: &ProjectId,
        now: Timestamp,
    ) -> Result<Option<StoredToken>, StoreError> {
        let reply = self.tokens.find(digest, project, now).await;
        self.pause().await;
        reply
    }

    async fn touch(&self, ids: &[RobotId]) -> Result<(), StoreError> {
        self.tokens.touch(ids).await
    }
}

impl SessionSource for Paused {
    async fn find_active(
        &self,
        _: &[u8; 32],
        _: Option<&ProjectId>,
        _: Timestamp,
    ) -> Result<Option<ActiveSession>, StoreError> {
        self.sessions.fetch_add(1, Ordering::Relaxed);
        self.pause().await;
        Ok(None)
    }
}

#[tokio::test]
async fn simultaneous_listeners_share_session_miss_and_project_token() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let limits = AuthLimits::DEFAULT;
    let sessions = Arc::new(SessionAuthenticator::new(source.clone(), &limits));
    let tokens = Arc::new(TokenAuthenticator::new(source.clone(), &limits));
    let auth = data_plane(&sessions, &tokens);
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let mut clients: Vec<_> = (0..16)
        .map(|_| auth.authenticate(Some(&pa), &credentials))
        .collect();
    let mut cx = Context::from_waker(Waker::noop());
    for client in &mut clients {
        assert!(client.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(source.sessions.load(Ordering::Relaxed), 1);
    source.release.add_permits(1);
    for client in &mut clients {
        assert!(client.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(source.tokens.finds(), 1);
    source.release.add_permits(1);
    for client in clients {
        assert_eq!(client.await.unwrap().role, Role::Editor);
    }
    assert_eq!(tokens.flush_last_used().await.unwrap(), 1);
}

#[tokio::test]
async fn revoked_during_lookup_cannot_publish_an_old_answer() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(source.clone(), &AuthLimits::DEFAULT);
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let mut stale = auth.authenticate(Some(&pa), &credentials);
    assert!(
        stale
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    source.tokens.revoke_all();
    auth.invalidate(&token_sha256(TOKEN));
    source.release.add_permits(2);
    assert!(matches!(stale.await, Err(AuthError::Busy)));
    assert!(refused(&auth.authenticate(Some(&pa), &credentials).await));
    assert_eq!(source.tokens.finds(), 2);
}

#[tokio::test]
async fn a_read_in_flight_when_a_robot_is_forgotten_caches_nothing() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(source.clone(), &AuthLimits::DEFAULT);
    let (pa, credentials) = (project("pa"), bearer(TOKEN));
    let mut raced = auth.authenticate(Some(&pa), &credentials);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(raced.as_mut().poll(&mut cx).is_pending());
    source.tokens.revoke_all();
    // Whichever robot: a read in flight cannot tell whom it will find.
    auth.forget_robot(&"deleted".parse().unwrap());
    source.release.add_permits(2);
    assert!(
        raced.await.is_ok(),
        "it answers its caller, who raced the delete"
    );
    assert!(refused(&auth.authenticate(Some(&pa), &credentials).await));
    assert_eq!(source.tokens.finds(), 2, "but cached nothing");
}

#[tokio::test]
async fn expiry_is_checked_after_the_lookup_returns() {
    let now = Timestamp::from_micros(10).unwrap();
    let end = Timestamp::from_micros(20).unwrap();
    let source = Paused::new(Table::default());
    source
        .tokens
        .insert_with_expiry(TOKEN, "pa", "editor", Some(end));
    let wall = Arc::new(std::sync::Mutex::new(now));
    let clock = Arc::clone(&wall);
    let auth = TokenAuthenticator::new(source.clone(), &AuthLimits::DEFAULT)
        .with_wall_clock(move || *clock.lock().unwrap());
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let mut stale = auth.authenticate(Some(&pa), &credentials);
    assert!(matches!(
        stale.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    *wall.lock().unwrap() = end;
    source.release.add_permits(1);
    assert!(refused(&stale.await));
}

#[tokio::test]
async fn waiting_is_bounded_and_cancelled_reads_free_the_slot() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let limits = AuthLimits {
        token_lookups: 1,
        credential_waiters: 1,
        ..AuthLimits::DEFAULT
    };
    let auth = TokenAuthenticator::new(source.clone(), &limits);
    let pa = project("pa");
    let pb = project("pb");
    let credentials = bearer(TOKEN);
    let request = || auth.authenticate(Some(&pa), &credentials);
    let mut cx = Context::from_waker(Waker::noop());
    let mut first = request();
    let mut cancelled = request();
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(cancelled.as_mut().poll(&mut cx).is_pending());
    assert!(matches!(
        request().as_mut().poll(&mut cx),
        Poll::Ready(Err(AuthError::Busy))
    ));
    drop(cancelled);
    // Cold on another project must not join even when a waiter slot is free.
    let mut other = auth.authenticate(Some(&pb), &credentials);
    assert!(matches!(
        other.as_mut().poll(&mut cx),
        Poll::Ready(Err(AuthError::Busy))
    ));
    let mut retry = request();
    assert!(retry.as_mut().poll(&mut cx).is_pending());
    assert_eq!(source.tokens.finds(), 1);
    drop(first);
    source.release.add_permits(1);
    assert!(
        matches!(retry.as_mut().poll(&mut cx), Poll::Ready(Ok(identity)) if identity.role == Role::Editor)
    );
    assert_eq!(source.tokens.finds(), 2);
}

#[tokio::test]
async fn old_lookup_cannot_detach_a_replacement_after_invalidation() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let auth = TokenAuthenticator::new(source.clone(), &AuthLimits::DEFAULT);
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let request = || auth.authenticate(Some(&pa), &credentials);
    let mut cx = Context::from_waker(Waker::noop());
    let mut old = request();
    assert!(old.as_mut().poll(&mut cx).is_pending());
    source.tokens.revoke_all();
    source.tokens.insert(TOKEN, "pa", "viewer");
    auth.invalidate(&token_sha256(TOKEN));
    let mut fresh = request();
    assert!(fresh.as_mut().poll(&mut cx).is_pending());
    source.release.add_permits(2);
    assert!(matches!(old.await, Err(AuthError::Busy)));
    assert_eq!(fresh.await.unwrap().role, Role::Viewer);
    assert_eq!(request().await.unwrap().role, Role::Viewer);
    assert_eq!(source.tokens.finds(), 2);
}

#[tokio::test]
async fn a_lookup_error_never_becomes_a_cached_refusal() {
    let source = Paused::new(Table::with(TOKEN, "pa", "invalid role"));
    let auth = TokenAuthenticator::new(source.clone(), &AuthLimits::DEFAULT);
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let request = || auth.authenticate(Some(&pa), &credentials);
    let mut cx = Context::from_waker(Waker::noop());
    let mut first = request();
    let mut second = request();
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(second.as_mut().poll(&mut cx).is_pending());
    source.release.add_permits(2);
    assert!(matches!(first.await, Err(AuthError::Lookup(_))));
    assert!(matches!(second.await, Err(AuthError::Lookup(_))));
    assert_eq!(source.tokens.finds(), 2);
}

#[tokio::test]
async fn independent_reader_limits_never_allow_a_robot_hit_to_bypass_session_busy() {
    let source = Paused::new(Table::with(TOKEN, "pa", "editor"));
    let limits = AuthLimits {
        token_lookups: 1,
        ..AuthLimits::DEFAULT
    };
    let sessions = Arc::new(SessionAuthenticator::new(source.clone(), &limits));
    let tokens = Arc::new(TokenAuthenticator::new(source.clone(), &limits));
    let auth = data_plane(&sessions, &tokens);
    let pa = project("pa");
    let credentials = bearer(TOKEN);
    let mut robot = auth.authenticate(Some(&pa), &credentials);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(robot.as_mut().poll(&mut cx).is_pending());
    source.release.add_permits(1);
    assert!(robot.as_mut().poll(&mut cx).is_pending());
    assert_eq!(source.tokens.finds(), 1);

    // One session lookup can proceed while the one robot lookup is pending.
    let other = bearer("another");
    let mut session = auth.authenticate(Some(&pa), &other);
    assert!(session.as_mut().poll(&mut cx).is_pending());
    assert_eq!(source.sessions.load(Ordering::Relaxed), 2);
    source.release.add_permits(1);
    let Poll::Ready(Ok(identity)) = robot.as_mut().poll(&mut cx) else {
        panic!("robot lookup did not finish");
    };
    assert_eq!(identity.role, Role::Editor);

    // Only the robot answer is warm. A fresh session read cannot be admitted.
    sessions.invalidate(&token_sha256(TOKEN));
    assert!(matches!(
        auth.authenticate(Some(&pa), &credentials).await,
        Err(AuthError::Busy)
    ));
    assert!(matches!(
        auth.reach(&credentials).await,
        Err(AuthError::Busy)
    ));
    assert_eq!(source.tokens.finds(), 1);
}
