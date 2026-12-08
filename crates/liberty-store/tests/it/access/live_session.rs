//! The two session lookups agree (migration `0123_live_session`): the
//! data plane's `Sessions::find_active_by_digest` and management's
//! `AccessCatalog::find_principal_by_token_digest` read sessions through
//! the one `liberty_sql.live_session`, so a revoked or expired session,
//! or one of a disabled user, is refused by both, and a session bound to a
//! project is refused elsewhere on the data plane while management carries
//! the binding for its admission to refuse. Human review: auth.

use liberty_core::{ProjectId, Timestamp, UserId};
use liberty_store::{
    NewProject, NewSession, NewUser, PresentedPrincipal, ResolvedPrincipal, Store,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::{Duration, OffsetDateTime};

use crate::fixture;

fn at(secs: i64) -> Timestamp {
    Timestamp::try_from(OffsetDateTime::now_utc() + Duration::seconds(secs)).unwrap()
}

/// What each lookup answers for one token: the data plane on `p1`, on
/// `p2` and with no project; management's principal and binding.
#[derive(Debug, PartialEq, Eq)]
struct Answers {
    data_p1: bool,
    data_p2: bool,
    data_global: bool,
    management: Option<PresentedPrincipal>,
}

async fn answers(store: &Store, digest: &[u8; 32], now: Timestamp) -> Answers {
    let (p1, p2): (ProjectId, ProjectId) = ("p1".parse().unwrap(), "p2".parse().unwrap());
    let sessions = store.access().sessions();
    let data = async |project| {
        sessions
            .find_active_by_digest(digest, project, now)
            .await
            .unwrap()
            .is_some()
    };
    Answers {
        data_p1: data(Some(&p1)).await,
        data_p2: data(Some(&p2)).await,
        data_global: data(None).await,
        management: store
            .access()
            .find_principal_by_token_digest(digest, now)
            .await
            .unwrap(),
    }
}

async fn user(store: &Store, id: &str) -> UserId {
    let user: UserId = id.parse().unwrap();
    let email = format!("{id}@example.test");
    let users = store.access().users();
    let new = NewUser {
        id: &user,
        email: &email,
        name: id,
        password_hash: None,
    };
    users.create(new).await.unwrap();
    user
}

async fn session(store: &Store, user: &UserId, digest: &[u8; 32], bound: Option<&ProjectId>) {
    let new = NewSession {
        user,
        token_sha256: digest,
        expires_at: at(3600),
    };
    let sessions = store.access().sessions();
    match bound {
        Some(project) => sessions.create_bound_to(new, project).await.unwrap(),
        None => sessions.create(new).await.unwrap(),
    };
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn both_lookups_refuse_the_same_sessions(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = fixture::store(pool, &connect);
    let p1: ProjectId = "p1".parse().unwrap();
    for project in ["p1", "p2"] {
        let new = NewProject::in_default_organization(project.parse().unwrap(), project);
        store.catalog().upsert_project(&new).await.unwrap();
    }
    let alice = user(&store, "alice").await;
    let dora = user(&store, "dora").await;
    let (wide, bound, revoked, disabled) = ([1_u8; 32], [2_u8; 32], [3_u8; 32], [4_u8; 32]);
    session(&store, &alice, &wide, None).await;
    session(&store, &alice, &bound, Some(&p1)).await;
    session(&store, &alice, &revoked, None).await;
    session(&store, &dora, &disabled, None).await;
    assert!(
        store
            .access()
            .sessions()
            .revoke_by_digest(&revoked)
            .await
            .unwrap()
    );
    store.access().users().disable(&dora).await.unwrap();

    let presented = |bound_project: Option<&ProjectId>| PresentedPrincipal {
        principal: ResolvedPrincipal::User(alice.clone()),
        bound_project: bound_project.cloned(),
    };
    let refused = || Answers {
        data_p1: false,
        data_p2: false,
        data_global: false,
        management: None,
    };
    let now = at(0);
    let cases = [
        (
            "user-wide",
            wide,
            now,
            Answers {
                data_p1: true,
                data_p2: true,
                data_global: true,
                management: Some(presented(None)),
            },
        ),
        (
            "bound to p1",
            bound,
            now,
            Answers {
                data_p1: true,
                management: Some(presented(Some(&p1))),
                ..refused()
            },
        ),
        ("expired", wide, at(7200), refused()),
        ("bound and expired", bound, at(7200), refused()),
        ("revoked", revoked, now, refused()),
        ("disabled user", disabled, now, refused()),
        ("unknown", [9_u8; 32], now, refused()),
    ];
    for (case, digest, now, expected) in cases {
        assert_eq!(answers(&store, &digest, now).await, expected, "{case}");
    }
}
