//! A session cached with [`AccessGenerations`]: hits do no work beyond the
//! cache (the hot path is unchanged for requests whose project did not
//! move and whose session did not end), and a moved project's or an ended
//! session's credentials are read again at once, with no clock moved past
//! the time to live.

use std::collections::HashSet;
use std::future::ready;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use liberty_auth::{
    AccessGenerations, AnyOf, AuthError, Authenticator, Credentials, GenerationSource,
    GenerationsFuture, LiveSessionsFuture, Role, SessionAuthenticator, SessionToken,
    TokenAuthenticator, data_plane,
};
use liberty_core::{AuthLimits, ProjectId};
use liberty_store::AccessGeneration;
use uuid::Uuid;

use super::{MemSessions, row_for, ts};
use crate::tokens::{Table, leak};

/// One project's generation and the sessions that ended, counting reads.
#[derive(Default)]
struct OneProject {
    generation: AtomicI64,
    reads: AtomicUsize,
    ended: Mutex<HashSet<Uuid>>,
    session_reads: AtomicUsize,
}

impl GenerationSource for &'static OneProject {
    fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let generation = AccessGeneration::new(self.generation.load(Ordering::SeqCst));
        Box::pin(ready(Ok(projects
            .iter()
            .map(|project| (project.clone(), generation))
            .collect())))
    }

    fn live_sessions<'a>(&'a self, sessions: &'a [Uuid]) -> LiveSessionsFuture<'a> {
        self.session_reads.fetch_add(1, Ordering::SeqCst);
        let ended = self.ended.lock().unwrap();
        let live = sessions.iter().filter(|id| !ended.contains(id));
        Box::pin(ready(Ok(live.copied().collect())))
    }
}

#[tokio::test]
async fn cached_sessions_do_no_extra_work_until_their_project_moves() {
    let token = SessionToken::generate();
    let sessions: &'static MemSessions = Box::leak(Box::default());
    sessions.insert(row_for(&token, "ed", ts(5_000), vec![("p1", "editor")]));
    let project: &'static OneProject = Box::leak(Box::default());
    let generations = AccessGenerations::new(project, &AuthLimits::DEFAULT);
    let auth = SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT)
        .with_wall_clock(|| ts(2_000))
        .with_generations(generations.clone());
    let p1: ProjectId = "p1".parse().unwrap();
    let bearer = Credentials::Bearer(token.expose().to_owned());

    for _ in 0..100 {
        let identity = auth.authenticate(Some(&p1), &bearer).await.unwrap();
        assert_eq!(identity.role, Role::Editor);
    }
    assert_eq!(sessions.lookups(), 1, "one session read for 100 requests");
    assert_eq!(
        project.reads.load(Ordering::SeqCst),
        1,
        "one generation read"
    );
    generations.revalidate().await.unwrap();
    auth.authenticate(Some(&p1), &bearer).await.unwrap();
    assert_eq!(
        sessions.lookups(),
        1,
        "an unmoved project keeps its entries"
    );

    project.generation.store(1, Ordering::SeqCst);
    generations.revalidate().await.unwrap();
    auth.authenticate(Some(&p1), &bearer).await.unwrap();
    assert_eq!(
        sessions.lookups(),
        2,
        "a moved project's entry is read again"
    );
    auth.authenticate(Some(&p1), &bearer).await.unwrap();
    assert_eq!(sessions.lookups(), 2, "and then cached again");
    auth.authenticate(None, &bearer).await.unwrap();
    auth.authenticate(None, &bearer).await.unwrap();
    assert_eq!(sessions.lookups(), 3, "the global host proves no role");
}

/// A revoked session (or one whose user was disabled) is refused on every
/// host after one revalidation; other sessions keep their cached entries,
/// and the pass reads every followed session in one statement.
#[tokio::test]
async fn an_ended_session_is_refused_after_one_revalidation_and_others_stay_cached() {
    let (ann, bob) = (SessionToken::generate(), SessionToken::generate());
    let sessions: &'static MemSessions = Box::leak(Box::default());
    let ann_row = row_for(&ann, "ann", ts(5_000), vec![("p1", "editor")]);
    let ann_id = ann_row.session_id;
    sessions.insert(ann_row);
    sessions.insert(row_for(&bob, "bob", ts(5_000), vec![("p1", "viewer")]));
    let project: &'static OneProject = Box::leak(Box::default());
    let generations = AccessGenerations::new(project, &AuthLimits::DEFAULT);
    let auth = SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT)
        .with_wall_clock(|| ts(2_000))
        .with_generations(generations.clone());
    let p1: ProjectId = "p1".parse().unwrap();
    let hosts = [Some(&p1), None];
    let bearer = |token: &SessionToken| Credentials::Bearer(token.expose().to_owned());
    for token in [&ann, &bob] {
        for host in hosts {
            auth.authenticate(host, &bearer(token)).await.unwrap();
        }
    }
    assert_eq!(sessions.lookups(), 4);

    sessions.revoke(&ann.sha256());
    project.ended.lock().unwrap().insert(ann_id);
    auth.authenticate(Some(&p1), &bearer(&ann)).await.unwrap();
    assert_eq!(sessions.lookups(), 4, "cached until the next revalidation");
    assert_eq!(generations.revalidate().await.unwrap().ended, 1);
    assert_eq!(project.session_reads.load(Ordering::SeqCst), 1);
    for host in hosts {
        let refused = auth.authenticate(host, &bearer(&ann)).await;
        assert!(
            matches!(refused, Err(AuthError::SessionNotFound)),
            "{host:?}"
        );
        auth.authenticate(host, &bearer(&bob)).await.unwrap();
    }
    assert_eq!(
        sessions.lookups(),
        6,
        "only the ended session is read again"
    );
}

/// Listener routes find the generations through the composed
/// authenticator: every composition answers the ones a part follows.
#[test]
fn compositions_answer_the_generations_their_parts_follow() {
    let limits = AuthLimits::DEFAULT;
    let sessions: &'static MemSessions = Box::leak(Box::default());
    let project: &'static OneProject = Box::leak(Box::default());
    let generations = AccessGenerations::new(project, &limits);
    let plain_sessions = Arc::new(SessionAuthenticator::new(sessions, &limits));
    let followed_sessions = Arc::new(
        SessionAuthenticator::new(sessions, &limits).with_generations(generations.clone()),
    );
    let plain_tokens = Arc::new(TokenAuthenticator::new(leak(Table::default()), &limits));
    let followed_tokens = Arc::new(
        TokenAuthenticator::new(leak(Table::default()), &limits).with_generations(generations),
    );
    let follows = |auth: &dyn Authenticator| auth.access_generations().is_some();

    assert!(follows(&data_plane(&followed_sessions, &plain_tokens)));
    assert!(follows(&data_plane(&plain_sessions, &followed_tokens)));
    assert!(!follows(&data_plane(&plain_sessions, &plain_tokens)));
    let first = AnyOf::new(Arc::clone(&followed_sessions), Arc::clone(&plain_tokens));
    assert!(follows(&first));
    let second = AnyOf::new(Arc::clone(&plain_sessions), Arc::clone(&followed_tokens));
    assert!(follows(&second));
    assert!(!follows(&AnyOf::new(plain_sessions, plain_tokens)));
    let shared: Arc<dyn Authenticator> = followed_sessions;
    assert!(follows(&shared));
}
