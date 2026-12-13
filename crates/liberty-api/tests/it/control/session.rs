//! A signed-in test setup shared by the control-plane tests: the dev token
//! for project `p1`, the dev login, and a CORS allowlist naming one Studio
//! origin for `p1`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use liberty_api::{AppState, AppStateBuilder, CorsPolicy, DEV_PROVIDER};
use liberty_auth::{DevLogin, DevToken, DevTokenAuthenticator, LoginSecret, User};
use liberty_core::{Limits, ProjectId};
use liberty_store::{Store, StoreOptions};
use liberty_testkit::builder_with_store;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

macro_rules! token {
    () => {
        "test-dev-token-0123456789abcdefghij"
    };
}

pub(crate) const TOKEN: &str = token!();
pub(crate) const BEARER: (&str, &str) = ("authorization", concat!("Bearer ", token!()));
pub(crate) const PROJECT: &str = "p1";
pub(crate) const HOST: &str = "p1.localhost";
pub(crate) const OTHER_HOST: &str = "p2.localhost";
pub(crate) const STUDIO: &str = "http://localhost:3333";
/// The dev login secret of these tests (not a devenv value).
pub(crate) const LOGIN_SECRET: &str = "test-login-secret-0123456789abcdef";

pub(crate) fn login_secret() -> LoginSecret {
    LoginSecret::new(LOGIN_SECRET.to_owned()).unwrap()
}

pub(crate) fn user() -> User {
    User::dev("u-dev", "Dev User", "dev@example.test", DEV_PROVIDER)
}

fn project() -> ProjectId {
    PROJECT.parse().unwrap()
}

/// `state` signed in: dev token and dev login for `p1`, `STUDIO` allowed.
pub(crate) fn signed_in(state: AppStateBuilder) -> AppStateBuilder {
    token_for(state, &[PROJECT])
}

/// `state` with the dev token valid in `projects` (and the dev login), but
/// `STUDIO` allowed for `p1` only.
pub(crate) fn token_for(state: AppStateBuilder, projects: &[&str]) -> AppStateBuilder {
    let token = DevToken::new(TOKEN.to_owned()).unwrap();
    state
        .auth(Arc::new(DevTokenAuthenticator::new(
            &token,
            user(),
            projects.iter().map(|id| id.parse().unwrap()).collect(),
        )))
        .dev_login(Some(DevLogin::new(token, &login_secret())))
        .cors(CorsPolicy::Allowlist(BTreeMap::from([(
            project(),
            BTreeSet::from([STUDIO.parse::<liberty_core::Origin>().unwrap()]),
        )])))
}

/// A signed-in state that never reaches a database.
pub(crate) fn offline() -> AppState {
    offline_builder().build().unwrap()
}

/// The builder of [`offline`].
pub(crate) fn offline_builder() -> AppStateBuilder {
    signed_in(liberty_testkit::offline_builder())
}

/// A signed-in state over a fresh migrated database holding project `p1`
/// (display name `Project One`, feature `studioComments`) and its public
/// dataset `d1`.
pub(crate) async fn with_database(pool: PgPoolOptions, connect: PgConnectOptions) -> AppState {
    signed_in(seeded(pool, connect, &[PROJECT]).await)
        .build()
        .unwrap()
}

/// A state (not signed in) over a fresh migrated database holding each of
/// `projects` (`p1` as above; others named `Other`) with a public dataset
/// `d1`.
pub(crate) async fn seeded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    projects: &[&str],
) -> AppStateBuilder {
    let seed = PgPool::connect_with(connect.clone()).await.unwrap();
    for id in projects {
        let (name, features) = if *id == PROJECT {
            ("Project One", "{studioComments}")
        } else {
            ("Other", "{}")
        };
        sqlx::query(
            "INSERT INTO projects (project_id, organization_id, display_name, features, created_at)
             VALUES ($1, 'default', $2, $3::text[], '2026-01-02T03:04:05Z')",
        )
        .bind(id)
        .bind(name)
        .bind(features)
        .execute(&seed)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO datasets (project_id, name, acl_mode, created_by, created_at)
             VALUES ($1, 'd1', 'public', 'u-dev', '2026-01-02T03:04:05Z')",
        )
        .bind(id)
        .execute(&seed)
        .await
        .unwrap();
    }
    seed.close().await;
    // As `liberty serve` binds it: Sanity's dataset writes run through
    // the management pipeline.
    builder_with_store(
        Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap(),
    )
    .management(&Limits::DEFAULT)
    .unwrap()
}
