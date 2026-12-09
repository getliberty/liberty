//! [`AnyOf`] and [`DataPlane`] must agree on identity and project reach,
//! including the precedence of a session, dev override and robot token.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use liberty_auth::{
    AnyOf, AuthError, Authenticator, Credentials, DataPlane, DevToken, DevTokenAuthenticator,
    Identity, ProjectReach, Role, SessionAuthenticator, SessionToken, TokenAuthenticator, User,
};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp, UserId};

use crate::sessions::{MemSessions, row_for};
use crate::tokens::{DEV_TOKEN, TOKEN, Table, bearer, leak};

fn sources() -> (&'static MemSessions, &'static Table) {
    (
        Box::leak(Box::new(MemSessions::default())),
        leak(Table::default()),
    )
}

#[tokio::test]
async fn any_of_tries_session_then_project_token() {
    let session_tok = SessionToken::generate();
    let p1: ProjectId = "p1".parse().unwrap();
    let now = Timestamp::from_micros(2_000_000_000).unwrap();
    let exp = Timestamp::from_micros(5_000_000_000).unwrap();

    let (sessions, tokens) = sources();
    sessions.insert(row_for(&session_tok, "alice", exp, vec![("p1", "viewer")]));
    tokens.insert(TOKEN, "p1", "administrator");

    let sessions_reader = Arc::new(
        SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT).with_wall_clock(move || now),
    );
    let tokens_reader = Arc::new(TokenAuthenticator::new(tokens, &AuthLimits::DEFAULT));
    let generic = AnyOf::new(Arc::clone(&sessions_reader), Arc::clone(&tokens_reader));
    let plane = DataPlane::new(sessions_reader, tokens_reader);
    for auth in [&generic as &dyn Authenticator, &plane] {
        let via_session = auth
            .authenticate(Some(&p1), &bearer(session_tok.expose()))
            .await
            .unwrap();
        assert_eq!(via_session.role, Role::Viewer);
        assert_eq!(via_session.user.as_ref().unwrap().id(), "alice");

        let via_token = auth.authenticate(Some(&p1), &bearer(TOKEN)).await.unwrap();
        assert_eq!(via_token.role, Role::Administrator);

        assert!(matches!(
            auth.authenticate(Some(&p1), &bearer("unknown-bearer"))
                .await,
            Err(AuthError::SessionNotFound)
        ));

        let lookups_before = sessions.lookups();
        let anon = auth
            .authenticate(Some(&p1), &Credentials::Anonymous)
            .await
            .unwrap();
        assert_eq!(anon, Identity::anonymous());
        assert_eq!(sessions.lookups(), lookups_before);
    }
}

#[tokio::test]
async fn each_credential_reaches_where_it_authenticates_without_a_lookup_per_project() {
    let session_tok = SessionToken::generate();
    let now = Timestamp::from_micros(2_000_000_000).unwrap();
    let exp = Timestamp::from_micros(5_000_000_000).unwrap();
    let (sessions, tokens) = sources();
    sessions.insert(row_for(&session_tok, "alice", exp, vec![("p1", "viewer")]));
    tokens.insert(TOKEN, "p1", "administrator");
    let dev_projects: BTreeSet<ProjectId> = ["p1".parse().unwrap(), "p3".parse().unwrap()].into();
    let auth = DataPlane::new(
        Arc::new(
            SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT).with_wall_clock(move || now),
        ),
        Arc::new(
            TokenAuthenticator::new(tokens, &AuthLimits::DEFAULT)
                .with_dev_token(dev(DEV_TOKEN, dev_projects.clone())),
        ),
    );

    // The global host authenticates first; the reach reuses its cached lookup.
    auth.authenticate(None, &bearer(session_tok.expose()))
        .await
        .unwrap();
    let lookups = sessions.lookups();
    let alice: UserId = "alice".parse().unwrap();
    let reach = auth.reach(&bearer(session_tok.expose())).await.unwrap();
    assert_eq!(reach, ProjectReach::Memberships(alice));
    assert_eq!(sessions.lookups(), lookups);

    let Ok(ProjectReach::Listed { projects, identity }) = auth.reach(&bearer(DEV_TOKEN)).await
    else {
        panic!("the dev token reaches its configured projects");
    };
    assert_eq!(projects, dev_projects);
    assert_eq!(identity.role, Role::Administrator);

    // A robot token is bound to a project the request names.
    for nowhere in [
        bearer(TOKEN),
        bearer("unknown-bearer"),
        Credentials::Anonymous,
    ] {
        assert_eq!(auth.reach(&nowhere).await.unwrap(), ProjectReach::Nowhere);
    }
}

/// Debug can reach an in-memory source containing raw digest bytes.
#[test]
fn data_plane_debug_redacts_source_rows() {
    let token = SessionToken::generate();
    let (sessions, tokens) = sources();
    let exp = Timestamp::from_micros(5_000_000_000).unwrap();
    sessions.insert(row_for(&token, "alice", exp, vec![("p1", "viewer")]));
    tokens.insert(token.expose(), "p1", "editor");
    let plane = DataPlane::new(
        Arc::new(SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT)),
        Arc::new(TokenAuthenticator::new(tokens, &AuthLimits::DEFAULT)),
    );
    let shown = format!("{plane:?}");
    assert!(!shown.contains(token.expose()));
    let bytes = format!("{:?}", token.sha256());
    assert!(!shown.contains(&bytes));
}

fn dev(token: &str, projects: BTreeSet<ProjectId>) -> DevTokenAuthenticator {
    let dev_user = User::dev("u-dev", "Dev", "dev@example.test", "dev");
    DevTokenAuthenticator::new(
        &DevToken::new(token.to_owned()).unwrap(),
        dev_user,
        projects,
    )
}

#[tokio::test]
async fn data_plane_preserves_session_then_dev_then_robot_precedence_at_expiry() {
    // All three sources recognize the same bearer on purpose.
    let token = SessionToken::generate();
    let credentials = bearer(token.expose());
    let (sessions, tokens) = sources();
    let exp = Timestamp::from_micros(20).unwrap();
    let wall = Arc::new(Mutex::new(Timestamp::from_micros(10).unwrap()));
    let clock = Arc::clone(&wall);
    sessions.insert(row_for(&token, "alice", exp, vec![("p1", "viewer")]));
    let p1: ProjectId = "p1".parse().unwrap();
    let p2: ProjectId = "p2".parse().unwrap();
    let p3: ProjectId = "p3".parse().unwrap();
    for project in ["p1", "p2", "p3"] {
        tokens.insert(token.expose(), project, "editor");
    }
    let projects: BTreeSet<_> = [p1.clone(), p2.clone()].into();
    let sessions = Arc::new(
        SessionAuthenticator::new(sessions, &AuthLimits::DEFAULT)
            .with_wall_clock(move || *clock.lock().unwrap()),
    );
    let token_reader = Arc::new(
        TokenAuthenticator::new(tokens, &AuthLimits::DEFAULT)
            .with_dev_token(dev(token.expose(), projects.clone())),
    );
    let generic = AnyOf::new(Arc::clone(&sessions), Arc::clone(&token_reader));
    let plane = DataPlane::new(sessions, token_reader);
    let cloned = plane.clone();
    let readers = [&plane as &dyn Authenticator, &generic, &cloned];
    for auth in readers {
        let session = auth.authenticate(Some(&p1), &credentials).await.unwrap();
        assert_eq!(session.role, Role::Viewer);
        assert_eq!(
            auth.reach(&credentials).await.unwrap(),
            ProjectReach::Memberships("alice".parse().unwrap())
        );
        // A live session answers on every project, with no role where its
        // user is no member (owner decisions F6): the dev token and the
        // robots are not consulted.
        for project in [&p2, &p3] {
            let stranger = auth
                .authenticate(Some(project), &credentials)
                .await
                .unwrap();
            assert_eq!(stranger.role, Role::Anonymous);
            assert_eq!(stranger.user.unwrap().id(), "alice");
        }
    }

    *wall.lock().unwrap() = exp;
    for auth in readers {
        let via_dev = auth.authenticate(Some(&p1), &credentials).await.unwrap();
        assert_eq!(via_dev.role, Role::Administrator);
        assert_eq!(
            auth.reach(&credentials).await.unwrap(),
            ProjectReach::Listed {
                projects: projects.clone(),
                identity: via_dev
            }
        );
        // An out-of-scope dev bearer must never fall through to a robot.
        assert!(matches!(
            auth.authenticate(Some(&p3), &credentials).await,
            Err(AuthError::SessionNotFound)
        ));
    }
    assert_eq!(tokens.finds(), 0);
}

/// The robot id a robot identity names.
fn robot_of(identity: &Identity) -> RobotId {
    identity.robot_id().unwrap().clone()
}

/// A deleted or rotated robot is refused on its next request through every
/// composition `serve` may wire, not after the cache's time to live; other
/// robots stay cached.
#[tokio::test]
async fn forgetting_a_robot_drops_its_cached_answers_at_once() {
    const OTHER: &str = "another-robot-token-0123456789abcdef";
    let limits = AuthLimits {
        token_cache_ttl: Duration::from_mins(5),
        ..AuthLimits::DEFAULT
    };
    let p1: ProjectId = "p1".parse().unwrap();
    for composition in ["tokens", "any_of", "data_plane"] {
        let (sessions, tokens) = sources();
        tokens.insert(TOKEN, "p1", "editor");
        tokens.insert(OTHER, "p1", "viewer");
        let sessions = Arc::new(SessionAuthenticator::new(sessions, &limits));
        let reader = Arc::new(TokenAuthenticator::new(tokens, &limits));
        let auth: Arc<dyn Authenticator> = match composition {
            "tokens" => reader,
            "any_of" => Arc::new(AnyOf::new(sessions, reader)),
            _ => Arc::new(DataPlane::new(sessions, reader)),
        };
        let robot = robot_of(&auth.authenticate(Some(&p1), &bearer(TOKEN)).await.unwrap());
        assert!(auth.authenticate(Some(&p1), &bearer(OTHER)).await.is_ok());
        tokens.revoke_all();
        assert!(
            auth.authenticate(Some(&p1), &bearer(TOKEN)).await.is_ok(),
            "{composition}: cached until forgotten (or the time to live ends)"
        );
        auth.forget_robot(&robot);
        assert!(
            matches!(
                auth.authenticate(Some(&p1), &bearer(TOKEN)).await,
                Err(AuthError::SessionNotFound)
            ),
            "{composition}: refused on the next request"
        );
        assert!(
            auth.authenticate(Some(&p1), &bearer(OTHER)).await.is_ok(),
            "{composition}: another robot stays cached"
        );
    }
}
