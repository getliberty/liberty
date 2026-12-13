//! One authenticator graph and shared Studio session cache per server.

use crate::config::{DevSetup, ServeConfig};
use anyhow::Context as _;
use liberty_api::PasswordLogin;
use liberty_auth::{
    AccessGenerations, Authenticator, SessionAuthenticator, TokenAuthenticator, data_plane,
};
use liberty_core::Limits;
use liberty_store::{Catalog, Store};
use std::sync::Arc;

pub(super) struct AuthWiring {
    pub(super) tokens: Arc<TokenAuthenticator<Catalog>>,
    /// The project access generations both caches follow; revalidated by
    /// the access revalidation worker.
    pub(super) access: AccessGenerations,
    pub(super) auth: Arc<dyn Authenticator>,
    pub(super) password_login: PasswordLogin,
}

/// Composes `SessionAuthenticator` and `TokenAuthenticator` via [`data_plane`] and
/// constructs [`PasswordLogin`] over the shared session cache handle. Both
/// caches follow one [`AccessGenerations`], so a membership change reaches
/// them (and open listeners) within one revalidation period. Human review:
/// auth.
pub(super) fn build_auth(
    config: &ServeConfig,
    dev: &DevSetup,
    store: &Store,
) -> anyhow::Result<AuthWiring> {
    let auth_limits = Limits::DEFAULT.auth;
    let access = AccessGenerations::new(store.catalog().clone(), &auth_limits);
    let tokens = dev.authenticator(store.catalog().clone(), &auth_limits, Some(&access));
    let sessions = Arc::new(
        SessionAuthenticator::new(store.clone(), &auth_limits).with_generations(access.clone()),
    );
    let password_login =
        PasswordLogin::new(Arc::clone(&sessions), auth_limits).context("invalid auth limits")?;
    let password_login = match config
        .oidc
        .provider()
        .context("invalid Studio OpenID Connect configuration")?
    {
        Some(provider) => password_login.with_oidc(provider),
        None => password_login,
    };
    let auth: Arc<dyn Authenticator> = Arc::new(data_plane(&sessions, &tokens));
    Ok(AuthWiring {
        tokens,
        access,
        auth,
        password_login,
    })
}
