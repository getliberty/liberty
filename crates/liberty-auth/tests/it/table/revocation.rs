//! A changed or removed membership over the real tables: the statement's
//! trigger moves the project's access generation, and once the node
//! revalidates, the next request of a cached session or robot token reads
//! its role again. A revoked session, a disabled user and a deleted user
//! are refused on every host after the same revalidation. No clock moves
//! past the cache's time to live.
//! Human review: auth (revocation).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liberty_auth::{
    AccessGenerations, AuthError, Authenticator, Credentials, Role, SessionAuthenticator,
    SessionToken, TokenAuthenticator,
};
use liberty_core::{AuthLimits, Timestamp, UserId};
use liberty_store::{NewSession, NewUser};
use liberty_testkit::seed_robot_token;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::store;

/// The test revalidates itself: no worker runs, so the trust window (two
/// periods plus the pass budget) is made longer than any test with the
/// budget.
const LIMITS: AuthLimits = AuthLimits {
    access_pass_budget: Duration::from_secs(60),
    ..AuthLimits::DEFAULT
};

/// A session of new user `id`, an editor of `p1`.
async fn editor_session(store: &liberty_store::Store, id: &str) -> Credentials {
    let ed: UserId = id.parse().unwrap();
    let access = store.access();
    let email = format!("{id}@example.test");
    let user = NewUser {
        id: &ed,
        email: &email,
        name: id,
        password_hash: None,
    };
    access.users().create(user).await.unwrap();
    let p1 = "p1".parse().unwrap();
    access
        .memberships()
        .upsert(&p1, &ed, "editor")
        .await
        .unwrap();
    let token = SessionToken::generate();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let hour = now + Duration::from_secs(3600);
    let expires = Timestamp::from_micros(i64::try_from(hour.as_micros()).unwrap()).unwrap();
    let session = NewSession {
        user: &ed,
        token_sha256: &token.sha256(),
        expires_at: expires,
    };
    access.sessions().create(session).await.unwrap();
    Credentials::Bearer(token.expose().to_owned())
}

#[sqlx::test]
async fn changed_and_removed_memberships_reach_cached_credentials_once_revalidated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, p1) = store(pool, connect).await;
    let limits = LIMITS;
    let generations = AccessGenerations::new(store.catalog().clone(), &limits);
    let sessions =
        SessionAuthenticator::new(store.clone(), &limits).with_generations(generations.clone());
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &limits)
        .with_generations(generations.clone());
    let session = editor_session(&store, "ed").await;
    let (_, robot) = seed_robot_token(&store, &p1, "editor", "ci").await;
    let robot = Credentials::Bearer(robot.expose().to_owned());
    let role = async |auth: &dyn Authenticator, credentials| {
        auth.authenticate(Some(&p1), credentials)
            .await
            .map(|identity| identity.role)
    };
    assert_eq!(role(&sessions, &session).await.unwrap(), Role::Editor);
    assert_eq!(role(&tokens, &robot).await.unwrap(), Role::Editor);

    for statement in [
        "UPDATE public.memberships SET role_name = 'viewer' WHERE user_id = 'ed'",
        "UPDATE public.robot_memberships SET role_names = ARRAY['viewer']",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    // Until this node revalidates, the cached roles answer (the bound).
    assert_eq!(role(&sessions, &session).await.unwrap(), Role::Editor);
    let found = generations.revalidate().await.unwrap();
    assert_eq!((found.followed, found.moved), (1, 1));
    assert_eq!(role(&sessions, &session).await.unwrap(), Role::Viewer);
    assert_eq!(role(&tokens, &robot).await.unwrap(), Role::Viewer);

    for statement in [
        "DELETE FROM public.memberships WHERE user_id = 'ed'",
        "DELETE FROM public.robot_memberships",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    generations.revalidate().await.unwrap();
    // A session is user-wide: its user, no longer a member, holds no role
    // (owner decisions F6). A robot belongs to the project and is gone.
    assert_eq!(role(&sessions, &session).await.unwrap(), Role::Anonymous);
    let removed = role(&tokens, &robot).await;
    assert!(
        matches!(removed, Err(AuthError::SessionNotFound)),
        "{removed:?}"
    );
}

#[sqlx::test]
async fn revoked_sessions_and_disabled_or_deleted_users_are_refused_once_revalidated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, p1) = store(pool, connect).await;
    let limits = LIMITS;
    let generations = AccessGenerations::new(store.catalog().clone(), &limits);
    let sessions =
        SessionAuthenticator::new(store.clone(), &limits).with_generations(generations.clone());
    let users = ["ed", "flo", "gus", "hal"];
    let mut held = Vec::new();
    for user in users {
        held.push(editor_session(&store, user).await);
    }
    let hosts = [Some(&p1), None];
    for (credentials, host) in held.iter().flat_map(|c| hosts.map(|host| (c, host))) {
        sessions.authenticate(host, credentials).await.unwrap();
    }

    let access = store.access();
    access
        .users()
        .disable(&"ed".parse().unwrap())
        .await
        .unwrap();
    let revoked = access
        .sessions()
        .revoke_all_for_user(&"flo".parse().unwrap())
        .await;
    assert_eq!(revoked.unwrap(), 1);
    sqlx::query("DELETE FROM public.users WHERE user_id = 'gus'")
        .execute(&pool)
        .await
        .unwrap();
    // Until this node revalidates, the cached sessions answer (the bound).
    sessions.authenticate(None, &held[0]).await.unwrap();
    let found = generations.revalidate().await.unwrap();
    assert_eq!(found.ended, 3, "{found:?}");
    for (credentials, host) in held[..3].iter().flat_map(|c| hosts.map(|host| (c, host))) {
        let refused = sessions.authenticate(host, credentials).await;
        assert!(
            matches!(refused, Err(AuthError::SessionNotFound)),
            "{refused:?}"
        );
    }
    for host in hosts {
        sessions.authenticate(host, &held[3]).await.unwrap();
    }
}
