//! Authentication and matching persisted membership for each run.

use std::{sync::Arc, time::SystemTime};

use anyhow::Context as _;
use liberty_api::PasswordLogin;
use liberty_auth::{
    Authenticator, DevToken, DevTokenAuthenticator, Password, PasswordHash, SessionAuthenticator,
    SessionToken, TokenAuthenticator, data_plane, hash_password,
};
use liberty_core::{AuthLimits, Timestamp, UserId};
use liberty_manage::{OrganizationRole, ProjectRole};
use liberty_store::{NewSession, Store};

use super::{BrowserLogin, server::ServerSpec};
use crate::devenv::DevEnv;

/// Choose one credential source. Session runs have no administrator bypass.
#[derive(Clone, Copy)]
pub(crate) enum Authentication<'a> {
    DevToken,
    Session {
        role: ProjectRole,
        /// The harness user's role in the default organization, if any.
        organization: Option<OrganizationRole>,
        browser: Option<&'a BrowserLogin>,
        peers: &'a [(ProjectRole, SessionToken)],
    },
}

impl Authentication<'_> {
    pub(super) async fn password_hash(self) -> anyhow::Result<Option<PasswordHash>> {
        let Self::Session {
            browser:
                Some(BrowserLogin {
                    password: Some(secret),
                    ..
                }),
            ..
        } = self
        else {
            return Ok(None);
        };
        let password = Password::new(secret.expose())?;
        let hash =
            tokio::task::spawn_blocking(move || hash_password(&password, &AuthLimits::DEFAULT))
                .await
                .context("hashing the harness password")??;
        Ok(Some(hash))
    }

    pub(super) const fn role(self) -> ProjectRole {
        match self {
            Self::DevToken => ProjectRole::Administrator,
            Self::Session { role, .. } => role,
        }
    }

    /// The harness user's role in the default organization: none for the
    /// dev token, which management never admits.
    pub(super) const fn organization_role(self) -> Option<OrganizationRole> {
        match self {
            Self::DevToken => None,
            Self::Session { organization, .. } => organization,
        }
    }
}

/// The verifier and the session management routes share one cache.
pub(super) struct Credentials {
    pub(super) auth: Arc<dyn Authenticator>,
    pub(super) login: Option<PasswordLogin>,
    pub(super) token: String,
}

/// Issue the harness user's credential and verify it as `liberty serve`
/// does: sessions, then the dev token (dev-token runs) and robot tokens
/// (`liberty_auth::data_plane`), so a token a scenario creates works.
pub(super) async fn configure(
    store: &Store,
    spec: &ServerSpec<'_>,
    user: &UserId,
) -> anyhow::Result<Credentials> {
    match spec.authentication {
        Authentication::DevToken => {
            let token = DevEnv::load()?.identity.token;
            let dev = DevTokenAuthenticator::new(
                &DevToken::new(token.clone()).context("the dev token of devenv.toml")?,
                spec.user.clone(),
                spec.catalog.keys().cloned().collect(),
            );
            let limits = AuthLimits::DEFAULT;
            let tokens = TokenAuthenticator::new(store.catalog().clone(), &limits);
            let sessions = Arc::new(SessionAuthenticator::new(store.clone(), &limits));
            let auth = data_plane(&sessions, &Arc::new(tokens.with_dev_token(dev)));
            Ok(Credentials {
                auth: Arc::new(auth),
                token,
                login: None,
            })
        }
        Authentication::Session { peers, browser, .. } => {
            let limits = AuthLimits::DEFAULT;
            let token = SessionToken::generate();
            let expiry = SystemTime::now()
                .checked_add(limits.session_ttl)
                .context("harness session expiry overflow")?
                .duration_since(SystemTime::UNIX_EPOCH)?;
            let expires_at = Timestamp::from_micros(i64::try_from(expiry.as_micros())?)?;
            issue(store, user, &token, expires_at).await?;
            for (role, session) in peers {
                let id = super::seed::add_peer(store, spec, *role).await?;
                issue(store, &id, session, expires_at).await?;
            }
            let sessions = Arc::new(SessionAuthenticator::new(store.clone(), &limits));
            let mut login = PasswordLogin::new(Arc::clone(&sessions), limits)?;
            if let Some(browser) = browser {
                login = login.with_oidc(browser.provider(store, user).await?);
            }
            let tokens = Arc::new(TokenAuthenticator::new(store.catalog().clone(), &limits));
            Ok(Credentials {
                auth: Arc::new(data_plane(&sessions, &tokens)),
                token: token.expose().to_owned(),
                login: Some(login),
            })
        }
    }
}

async fn issue(
    store: &Store,
    user: &UserId,
    token: &SessionToken,
    expires_at: Timestamp,
) -> anyhow::Result<()> {
    store
        .access()
        .sessions()
        .create(NewSession {
            user,
            token_sha256: &token.sha256(),
            expires_at,
        })
        .await
        .with_context(|| format!("creating harness session for {user}"))?;
    Ok(())
}
