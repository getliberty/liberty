//! Console sessions are purpose-bound, user-only and rechecked per request.

mod history;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use liberty_auth::{
    Credentials, LoginError, Password, PasswordAuthenticator, PasswordSession, SessionToken,
    hash_password,
};
use liberty_core::{AuthLimits, UserId};
use liberty_manage::{ConsoleAuth, Principal, PrincipalResolver, ResolveError};
use liberty_store::{NewRobot, NewUser, PrincipalKind, RobotResourceKind, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::OPTIONS;

const IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const EMAIL: &str = "operator@example.com";
const PASSWORD: &str = "a local test password";
const LIMITS: AuthLimits = AuthLimits {
    failed_login_per_hour_per_account: 1,
    ..AuthLimits::DEFAULT
};

struct Login {
    store: Store,
    user: UserId,
    passwords: Arc<PasswordAuthenticator>,
    console: ConsoleAuth,
}

impl Login {
    async fn new(pool: PgPoolOptions, connect: PgConnectOptions) -> Self {
        let store = Store::from_pool(pool.connect_lazy_with(connect), OPTIONS).unwrap();
        store.migrate().await.unwrap();
        let passwords = Arc::new(PasswordAuthenticator::new(LIMITS).unwrap());
        let hash = hash_password(&Password::new(PASSWORD).unwrap(), &LIMITS).unwrap();
        let user = "operator".parse().unwrap();
        store
            .access()
            .users()
            .create(NewUser {
                id: &user,
                email: EMAIL,
                name: "Operator",
                password_hash: Some(hash.as_str()),
            })
            .await
            .unwrap();
        let console = ConsoleAuth::new(store.clone(), passwords.clone());
        Self {
            store,
            user,
            passwords,
            console,
        }
    }

    async fn cookie(&self) -> SessionToken {
        self.console
            .login(IP, EMAIL, PASSWORD.into())
            .await
            .unwrap()
            .token
    }
}

#[sqlx::test(migrations = false)]
async fn console_and_studio_reject_each_others_credentials(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect).await;
    let console = &login.console;
    let cookie = login.cookie().await;
    let studio = login
        .passwords
        .login(
            &login.store,
            IP,
            EMAIL,
            PASSWORD.into(),
            PasswordSession::Studio,
        )
        .await
        .unwrap();
    let resolver = PrincipalResolver::for_store(login.store.clone(), &LIMITS);
    assert!(matches!(
        resolver
            .resolve(&Credentials::Bearer(cookie.expose().to_owned()))
            .await,
        Err(ResolveError::Unauthenticated)
    ));
    assert!(matches!(
        console.resolve(studio.token.expose()).await,
        Err(ResolveError::Unauthenticated)
    ));
    assert!(!console.logout(studio.token.expose()).await.unwrap());
    let caller = resolver
        .resolve(&Credentials::Bearer(studio.token.expose().to_owned()))
        .await
        .unwrap();
    assert_eq!(caller.principal(), &Principal::User(login.user));
    assert!(console.logout(cookie.expose()).await.unwrap());
    assert!(matches!(
        console.resolve(cookie.expose()).await,
        Err(ResolveError::Unauthenticated)
    ));
}

#[sqlx::test(migrations = false)]
async fn console_reloads_admin_status_and_rejects_disabled_users(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect).await;
    let cookie = login.cookie().await;
    let console = &login.console;
    let admins = login.store.access().instance_admins();
    assert!(
        !console
            .resolve(cookie.expose())
            .await
            .unwrap()
            .is_instance_admin()
    );
    admins
        .grant(PrincipalKind::User, login.user.as_str(), "operator")
        .await
        .unwrap();
    assert!(
        console
            .resolve(cookie.expose())
            .await
            .unwrap()
            .is_instance_admin()
    );
    assert!(
        admins
            .revoke(PrincipalKind::User, login.user.as_str())
            .await
            .unwrap()
    );
    assert!(
        !console
            .resolve(cookie.expose())
            .await
            .unwrap()
            .is_instance_admin()
    );
    login
        .store
        .access()
        .users()
        .disable(&login.user)
        .await
        .unwrap();
    assert!(matches!(
        console.resolve(cookie.expose()).await,
        Err(ResolveError::Unauthenticated)
    ));
}

/// A console session logged out through one console process, or revoked
/// with all of its user's sessions, is refused by every other one on the
/// next request: found principals are read again per request.
#[sqlx::test(migrations = false)]
async fn console_refuses_a_logged_out_or_revoked_session_on_every_process(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect).await;
    let other = ConsoleAuth::new(login.store.clone(), login.passwords.clone());
    let (first, second) = (login.cookie().await, login.cookie().await);
    for cookie in [&first, &second] {
        other.resolve(cookie.expose()).await.unwrap();
    }
    assert!(login.console.logout(first.expose()).await.unwrap());
    let refused = other.resolve(first.expose()).await;
    assert!(
        matches!(refused, Err(ResolveError::Unauthenticated)),
        "{refused:?}"
    );
    other.resolve(second.expose()).await.unwrap();
    let sessions = login.store.access().sessions();
    assert_eq!(sessions.revoke_all_for_user(&login.user).await.unwrap(), 1);
    let refused = other.resolve(second.expose()).await;
    assert!(
        matches!(refused, Err(ResolveError::Unauthenticated)),
        "{refused:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn console_uses_studio_password_throttle(pool: PgPoolOptions, connect: PgConnectOptions) {
    let login = Login::new(pool, connect).await;
    assert!(matches!(
        login.console.login(IP, EMAIL, "incorrect".into()).await,
        Err(LoginError::InvalidCredentials)
    ));
    assert!(matches!(
        login
            .passwords
            .login(
                &login.store,
                IP,
                EMAIL,
                PASSWORD.into(),
                PasswordSession::Studio
            )
            .await,
        Err(LoginError::Throttled(_))
    ));
}

#[sqlx::test(migrations = false)]
async fn console_never_accepts_a_robot_even_with_a_matching_scoped_digest(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect.clone()).await;
    let db = sqlx::PgPool::connect_with(connect).await.unwrap();
    sqlx::query("INSERT INTO public.organizations (organization_id, name) VALUES ('acme', 'Acme')")
        .execute(&db)
        .await
        .unwrap();
    let cookie = SessionToken::generate();
    login
        .store
        .access()
        .robots()
        .create(NewRobot {
            id: &"robot1".parse().unwrap(),
            label: "Robot",
            token_sha256: &PasswordSession::Console.digest(cookie.expose()),
            created_by: login.user.as_str(),
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: "acme",
        })
        .await
        .unwrap();
    assert!(matches!(
        login.console.resolve(cookie.expose()).await,
        Err(ResolveError::Unauthenticated)
    ));
}

#[sqlx::test(migrations = false)]
async fn console_honors_server_side_expiry_after_a_successful_lookup(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect.clone()).await;
    let cookie = login.cookie().await;
    let caller = login.console.resolve(cookie.expose()).await.unwrap();
    assert_eq!(caller.principal(), &Principal::User(login.user));
    let db = sqlx::PgPool::connect_with(connect).await.unwrap();
    let changed = sqlx::query(
        "UPDATE public.sessions SET created_at = now() - interval '2 days',
            expires_at = now() - interval '1 day' WHERE token_sha256 = $1",
    )
    .bind(PasswordSession::Console.digest(cookie.expose()).as_slice())
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    assert!(matches!(
        login.console.resolve(cookie.expose()).await,
        Err(ResolveError::Unauthenticated)
    ));
}
