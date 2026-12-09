//! Project tokens over the store's real token table (`#[sqlx::test]`): the
//! wiring the in-memory table of `tokens.rs` cannot prove. A seeded robot's
//! token authenticates through the [`Catalog`] adapter of `TokenSource`,
//! and its use lands in `last_used_at`.

mod revocation;
mod robots;

use std::time::{SystemTime, UNIX_EPOCH};

use liberty_auth::{
    AuthError, Authenticator, Credentials, Role, SessionAuthenticator, SessionToken,
    TOKEN_USER_PREFIX, TokenAuthenticator, token_sha256,
};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp, UserId};
use liberty_store::{
    NewProject, NewRobot, NewSession, NewUser, RobotResourceKind, Store, StoreOptions,
};
use liberty_testkit::seed_robot_token;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::types::time::OffsetDateTime;

/// A migrated store with project `p1`, and its pool.
async fn store(pool: PgPoolOptions, connect: PgConnectOptions) -> (Store, PgPool, ProjectId) {
    let pool = pool.connect_lazy_with(connect);
    let store = Store::from_pool(pool.clone(), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    let p1: ProjectId = "p1".parse().unwrap();
    let project = NewProject::in_default_organization(p1.clone(), "P1".to_owned());
    store.catalog().upsert_project(&project).await.unwrap();
    (store, pool, p1)
}

#[sqlx::test]
async fn a_robot_token_authenticates_with_its_role(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, pool, p1) = store(pool, connect).await;
    let (id, token) = seed_robot_token(&store, &p1, "editor", "ci").await;
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let bearer = Credentials::Bearer(token.expose().to_owned());
    let identity = auth.authenticate(Some(&p1), &bearer).await.unwrap();
    assert_eq!(identity.role, Role::Editor);
    let user = identity.user.unwrap();
    assert_eq!(user.id(), format!("{TOKEN_USER_PREFIX}{id}"));
    assert_eq!(user.robot_id(), Some(&id));

    let last_used = || async {
        sqlx::query_scalar::<_, Option<OffsetDateTime>>(
            "SELECT last_used_at FROM public.robots WHERE robot_id = $1",
        )
        .bind(id.as_str())
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(last_used().await, None);
    assert_eq!(auth.flush_last_used().await.unwrap(), 1);
    assert!(last_used().await.is_some());
}

/// 256-bit [`SessionToken`] persists only its 32-byte SHA-256 digest in
/// `public.sessions` and authenticates end-to-end via `SessionAuthenticator<Store>`.
#[sqlx::test]
async fn session_token_is_256_bits_and_stored_as_digest(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, pool, p1) = store(pool, connect).await;
    let alice: UserId = "alice".parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &alice,
            email: "alice@example.test",
            name: "Alice",
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&p1, &alice, "administrator")
        .await
        .unwrap();

    let token = SessionToken::generate();
    assert_eq!(token.expose().len(), 64, "256 bits hex-encoded = 64 chars");
    let digest = token.sha256();
    let expected: [u8; 32] = Sha256::digest(token.expose().as_bytes()).into();
    assert_eq!(digest, expected);

    let now_secs = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let future = Timestamp::from_micros((now_secs + 3600) * 1_000_000).unwrap();
    let stored = store
        .access()
        .sessions()
        .create(NewSession {
            user: &alice,
            token_sha256: &digest,
            expires_at: future,
        })
        .await
        .unwrap();
    assert_eq!(stored.id.get_version_num(), 7);

    // Raw token text is never present in `public.sessions`; only the 32-byte digest is stored.
    let raw_digest: Vec<u8> =
        sqlx::query_scalar("SELECT token_sha256 FROM public.sessions WHERE session_id = $1")
            .bind(stored.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(raw_digest.as_slice(), &digest[..]);
    assert_ne!(raw_digest.as_slice(), token.expose().as_bytes());

    let auth = SessionAuthenticator::new(store, &AuthLimits::DEFAULT);
    let id = auth
        .authenticate(Some(&p1), &Credentials::Bearer(token.expose().to_owned()))
        .await
        .unwrap();
    assert_eq!(id.role, Role::Administrator);
    assert_eq!(id.user.as_ref().unwrap().id(), "alice");
    assert_eq!(id.user.as_ref().unwrap().email(), "alice@example.test");
}

#[sqlx::test]
async fn expired_robot_is_401_over_postgres(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, _pool, p1) = store(pool, connect).await;
    let secret = "expired-robot-token-0123456789abcdefghijklmnopqrstuvwxyz01234567";
    let digest = token_sha256(secret);
    let robot_id: RobotId = "rob-expired".parse().unwrap();
    let past = Timestamp::from_micros(1_000_000).unwrap();

    store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot_id,
            label: "expired",
            token_sha256: &digest,
            created_by: "ops",
            expires_at: Some(past),
            managed_by_kind: RobotResourceKind::Project,
            managed_by_id: p1.as_str(),
        })
        .await
        .unwrap();
    store
        .access()
        .robot_memberships()
        .upsert(
            &robot_id,
            RobotResourceKind::Project,
            p1.as_str(),
            &["administrator"],
        )
        .await
        .unwrap();

    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let outcome = auth
        .authenticate(Some(&p1), &Credentials::Bearer(secret.to_owned()))
        .await;
    assert!(
        matches!(outcome, Err(AuthError::SessionNotFound)),
        "{outcome:?}"
    );
}
