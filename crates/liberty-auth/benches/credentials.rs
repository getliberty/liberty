//! Warm production composition through the same trait object as serve.
//! Fixed clocks keep the cache hot. Only the untimed first request needs
//! the sources, which return synthetic identities without any I/O.

use std::future::{Future, ready};
use std::hint::black_box;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_auth::{
    AuthError, Authenticator, Credentials, DevToken, DevTokenAuthenticator, Identity, Role,
    SessionAuthenticator, SessionSource, SessionToken, TokenAuthenticator, TokenSource, User,
    data_plane,
};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp};
use liberty_store::{ActiveSession, StoreError, StoredToken};
use uuid::Uuid;

#[derive(Clone, Copy, Debug)]
enum Source {
    Session,
    Robot,
    Missing,
}

impl SessionSource for Source {
    fn find_active(
        &self,
        _: &[u8; 32],
        _: Option<&ProjectId>,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<ActiveSession>, StoreError>> + Send {
        ready(Ok(matches!(self, Self::Session).then(|| ActiveSession {
            session_id: Uuid::now_v7(),
            user_id: "bench".parse().unwrap(),
            email: "bench@example.test".into(),
            name: "Reader".into(),
            created_at: now,
            expires_at: Timestamp::from_micros(1_000_000).unwrap(),
            role_name: Some("viewer".into()),
        })))
    }
}

impl TokenSource for Source {
    fn find(
        &self,
        _: &[u8; 32],
        project: &ProjectId,
        _: Timestamp,
    ) -> impl Future<Output = Result<Option<StoredToken>, StoreError>> + Send {
        ready(Ok(matches!(self, Self::Robot).then(|| StoredToken {
            project: project.clone(),
            id: Uuid::now_v7().to_string().parse().unwrap(),
            label: "CI".into(),
            roles: vec!["editor".into()],
            expires_at: None,
        })))
    }

    fn touch(&self, _: &[RobotId]) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }
}

fn warm(source: Source, dev: Option<DevTokenAuthenticator>) -> impl Authenticator {
    let limits = &AuthLimits::DEFAULT;
    let instant = Instant::now();
    let wall = Timestamp::from_micros(0).unwrap();
    let sessions = SessionAuthenticator::new(source, limits)
        .with_clock(move || instant)
        .with_wall_clock(move || wall);
    let mut tokens = TokenAuthenticator::new(source, limits)
        .with_clock(move || instant)
        .with_wall_clock(move || wall);
    if let Some(dev) = dev {
        tokens = tokens.with_dev_token(dev);
    }
    data_plane(&Arc::new(sessions), &Arc::new(tokens))
}

fn authenticate(
    auth: &dyn Authenticator,
    project: &ProjectId,
    credentials: &Credentials,
) -> Result<Identity, AuthError> {
    let mut request = auth.authenticate(Some(project), credentials);
    let Poll::Ready(result) = request
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("in-memory authentication waited for I/O");
    };
    result
}

fn credentials(c: &mut Criterion) {
    let project: ProjectId = "bench".parse().unwrap();
    let token = Credentials::Bearer(SessionToken::generate().expose().to_owned());
    let dev = DevTokenAuthenticator::new(
        &DevToken::generate(),
        User::dev("local", "Local", "local@example.test", "local"),
        [project.clone()].into(),
    );
    for (name, source, dev) in [
        ("session", Source::Session, None),
        ("robot", Source::Robot, None),
        ("robot_dev_configured", Source::Robot, Some(dev)),
        ("unknown", Source::Missing, None),
    ] {
        let auth = warm(source, dev);
        let auth: &dyn Authenticator = black_box(&auth);
        let result = authenticate(auth, &project, &token);
        match source {
            Source::Session => assert_eq!(result.unwrap().role, Role::Viewer),
            Source::Robot => assert_eq!(result.unwrap().role, Role::Editor),
            Source::Missing => assert!(matches!(result, Err(AuthError::SessionNotFound))),
        }
        c.bench_function(&format!("credentials/{name}"), |b| {
            b.iter(|| authenticate(auth, &project, black_box(&token)));
        });
    }
}

criterion_group!(benches, credentials);
criterion_main!(benches);
