//! Integration tests for [`SessionAuthenticator`] over an in-memory
//! [`SessionSource`] (membership binding, project isolation, expiry, revocation,
//! and cache behavior), the time a session has left (`expiry`) and the
//! cache following project access generations (`generations`).

mod expiry;
mod generations;

use std::future::{Future, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_auth::{
    AuthError, Authenticator, Credentials, Role, SessionAuthenticator, SessionSource, SessionToken,
};
use liberty_core::{AuthLimits, ProjectId, Timestamp, UserId};
use liberty_store::{ActiveSession, StoreError};
use uuid::Uuid;

fn project(id: &str) -> ProjectId {
    id.parse().unwrap()
}

fn user_id(id: &str) -> UserId {
    id.parse().unwrap()
}

fn bearer(token: &str) -> Credentials {
    Credentials::Bearer(token.to_owned())
}

fn ts(secs_from_epoch: i64) -> Timestamp {
    Timestamp::from_micros(secs_from_epoch * 1_000_000).unwrap()
}

#[derive(Debug, Default)]
pub(crate) struct MemSessions {
    rows: Mutex<Vec<MemRow>>,
    lookups: AtomicUsize,
}

#[derive(Debug, Clone)]
pub(crate) struct MemRow {
    pub(crate) digest: [u8; 32],
    pub(crate) session_id: Uuid,
    pub(crate) user_id: UserId,
    pub(crate) email: String,
    pub(crate) name: String,
    pub(crate) expires_at: Timestamp,
    pub(crate) revoked: bool,
    pub(crate) disabled: bool,
    pub(crate) memberships: Vec<(ProjectId, String)>,
}

impl MemSessions {
    pub(crate) fn insert(&self, row: MemRow) {
        self.rows.lock().unwrap().push(row);
    }

    pub(crate) fn revoke(&self, digest: &[u8; 32]) {
        for row in self.rows.lock().unwrap().iter_mut() {
            if &row.digest == digest {
                row.revoked = true;
            }
        }
    }

    fn disable(&self, user: &UserId) {
        for row in self.rows.lock().unwrap().iter_mut() {
            if &row.user_id == user {
                row.disabled = true;
            }
        }
    }

    pub(crate) fn lookups(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }
}

impl SessionSource for &'static MemSessions {
    fn find_active(
        &self,
        sha256: &[u8; 32],
        project: Option<&ProjectId>,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<ActiveSession>, StoreError>> + Send {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        let rows = self.rows.lock().unwrap();
        let found = rows
            .iter()
            .find(|r| &r.digest == sha256 && !r.revoked && !r.disabled && r.expires_at > now)
            .map(|r| ActiveSession {
                session_id: r.session_id,
                user_id: r.user_id.clone(),
                email: r.email.clone(),
                name: r.name.clone(),
                created_at: ts(1_000),
                expires_at: r.expires_at,
                role_name: project.and_then(|p| {
                    r.memberships
                        .iter()
                        .find(|(mp, _)| mp == p)
                        .map(|(_, role)| role.clone())
                }),
            });
        ready(Ok(found))
    }
}

pub(crate) fn row_for(
    token: &SessionToken,
    uid: &str,
    exp: Timestamp,
    memberships: Vec<(&str, &str)>,
) -> MemRow {
    MemRow {
        digest: token.sha256(),
        session_id: Uuid::now_v7(),
        user_id: user_id(uid),
        email: format!("{uid}@example.test"),
        name: uid.to_owned(),
        expires_at: exp,
        revoked: false,
        disabled: false,
        memberships: memberships
            .into_iter()
            .map(|(p, r)| (project(p), r.to_owned()))
            .collect(),
    }
}

#[tokio::test]
async fn session_bound_to_user_and_membership_role() {
    let token = SessionToken::generate();
    let table: &'static MemSessions = Box::leak(Box::new(MemSessions::default()));
    table.insert(row_for(
        &token,
        "alice",
        ts(5_000),
        vec![("p1", "administrator"), ("p2", "viewer")],
    ));
    let auth = SessionAuthenticator::new(table, &AuthLimits::DEFAULT).with_wall_clock(|| ts(2_000));

    let id_p1 = auth
        .authenticate(Some(&project("p1")), &bearer(token.expose()))
        .await
        .unwrap();
    assert_eq!(id_p1.role, Role::Administrator);
    assert_eq!(id_p1.user.as_ref().unwrap().id(), "alice");

    // Same session on a second project resolves that project's distinct role.
    let id_p2 = auth
        .authenticate(Some(&project("p2")), &bearer(token.expose()))
        .await
        .unwrap();
    assert_eq!(id_p2.role, Role::Viewer);

    // Repeated request on p1 hits the shared DigestCache without re-querying.
    let lookups_before = table.lookups();
    assert_eq!(
        auth.authenticate(Some(&project("p1")), &bearer(token.expose()))
            .await
            .unwrap(),
        id_p1
    );
    assert_eq!(table.lookups(), lookups_before);

    // Global host (`None`) resolves the user with zero project/dataset permissions.
    let global = auth
        .authenticate(None, &bearer(token.expose()))
        .await
        .unwrap();
    assert_eq!(global.user.as_ref().unwrap().id(), "alice");
    assert_eq!(global.role, Role::Anonymous);
}

/// A session is user-wide: on a project where its user is no member it
/// holds no role there (owner decisions F6), never another project's role.
#[tokio::test]
async fn session_without_membership_holds_no_role_on_that_project() {
    let token = SessionToken::generate();
    let table: &'static MemSessions = Box::leak(Box::new(MemSessions::default()));
    table.insert(row_for(&token, "alice", ts(5_000), vec![("p1", "editor")]));
    let auth = SessionAuthenticator::new(table, &AuthLimits::DEFAULT).with_wall_clock(|| ts(2_000));

    let on_p1 = auth
        .authenticate(Some(&project("p1")), &bearer(token.expose()))
        .await
        .unwrap();
    assert_eq!(on_p1.role, Role::Editor);

    // On p2 where alice has NO membership: alice with no role, never p1's.
    let on_p2 = auth
        .authenticate(Some(&project("p2")), &bearer(token.expose()))
        .await
        .unwrap();
    assert_eq!(on_p2.user.as_ref().unwrap().id(), "alice");
    assert_eq!(on_p2.role, Role::Anonymous);
    assert_eq!(on_p2.role_names().count(), 0);
}

#[tokio::test]
async fn expired_or_revoked_session_is_401() {
    let ttl = Duration::from_secs(5);
    let limits = AuthLimits {
        token_cache_ttl: ttl,
        ..AuthLimits::DEFAULT
    };
    let (token_exp, token_rev, token_dis) = (
        SessionToken::generate(),
        SessionToken::generate(),
        SessionToken::generate(),
    );
    let table: &'static MemSessions = Box::leak(Box::new(MemSessions::default()));
    table.insert(row_for(
        &token_exp,
        "u-exp",
        ts(3_000),
        vec![("p1", "editor")],
    ));
    table.insert(row_for(
        &token_rev,
        "u-rev",
        ts(10_000),
        vec![("p1", "editor")],
    ));
    table.insert(row_for(
        &token_dis,
        "u-dis",
        ts(10_000),
        vec![("p1", "editor")],
    ));

    let mono_start = Instant::now();
    let mono_now = Arc::new(Mutex::new(mono_start));
    let wall_now = Arc::new(Mutex::new(ts(2_000)));
    let mono_clock = Arc::clone(&mono_now);
    let wall_clock = Arc::clone(&wall_now);
    let auth = SessionAuthenticator::new(table, &limits)
        .with_clock(move || *mono_clock.lock().unwrap())
        .with_wall_clock(move || *wall_clock.lock().unwrap());

    let p1 = project("p1");
    for tok in [&token_exp, &token_rev, &token_dis] {
        assert!(
            auth.authenticate(Some(&p1), &bearer(tok.expose()))
                .await
                .is_ok()
        );
    }

    // Wall-clock reaches expiry: refused immediately even within cache TTL.
    *wall_now.lock().unwrap() = ts(3_000);
    assert!(matches!(
        auth.authenticate(Some(&p1), &bearer(token_exp.expose()))
            .await,
        Err(AuthError::SessionNotFound)
    ));

    // Revoke + explicit invalidation refuses immediately.
    table.revoke(&token_rev.sha256());
    auth.invalidate(&token_rev.sha256());
    assert!(matches!(
        auth.authenticate(Some(&p1), &bearer(token_rev.expose()))
            .await,
        Err(AuthError::SessionNotFound)
    ));

    // Disabled user stops working once cache TTL elapses.
    table.disable(&user_id("u-dis"));
    *mono_now.lock().unwrap() = mono_start + ttl;
    assert!(matches!(
        auth.authenticate(Some(&p1), &bearer(token_dis.expose()))
            .await,
        Err(AuthError::SessionNotFound)
    ));
}
