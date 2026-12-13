//! The dev identity `serve` can be given: a dev user, the dev project it is
//! valid in (upserted at start), the dev login, and the dev token. Every
//! value comes from flags or `LIBERTY_DEV_*`; `cargo xtask dev` derives
//! them from `deploy/dev/devenv.toml`, so no dev value is written here.
//!
//! **Security (human review; security audit 2026-12-03, SEC-3 and SEC-8):**
//! the dev login hands the dev token to whoever starts it, so it needs the
//! per-start login secret (`LoginSecret`, at least 32 bytes; generated per
//! start unless `LIBERTY_DEV_LOGIN_SECRET` gives one, as `cargo xtask dev`
//! does for the Studio it generates; environment only, never a flag, since
//! `ps` shows flags). The server prints the login URL to
//! its terminal, never to the log. A proxy on the same machine forwards
//! remote callers with a `localhost` Host, so the secret, not the bind or
//! the Host, is what keeps them out. [`DevConfig::setup`] still refuses a
//! dev token or dev login unless `--listen` is a loopback address **and**
//! every API suffix is `localhost` or below it. There is no opt-out. The
//! token is at least 32 bytes (`DevToken`); with the dev login and no token
//! given, a fresh one is generated per start and only the login hands it
//! out. Token and secret never appear in `Debug` output.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use clap::{ArgAction, Args};
use liberty_auth::{
    AccessGenerations, DevLogin, DevToken, DevTokenAuthenticator, DevTokenError, LoginSecret,
    LoginSecretError, TOKEN_USER_PREFIX, TokenAuthenticator, User,
};
use liberty_core::{AuthLimits, ProjectId};
use liberty_store::{Catalog, NewProject};
use liberty_wire::hosts::{HostName, LOCAL_API_SUFFIX};

/// The dev identity flags. Without a dev token and the dev login, the
/// server accepts project tokens only.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct DevConfig {
    /// A user token (at least 32 visible ASCII characters) for the dev user,
    /// an administrator on the global host and in the dev project. Set it
    /// in the environment, not as a flag (`ps` shows flags). Without it, the
    /// dev login generates one per start.
    #[arg(long = "dev-token", env = "LIBERTY_DEV_TOKEN", hide_env_values = true, value_parser = dev_token)]
    pub(crate) token: Option<DevToken>,
    /// Offer the dev login (`/auth/login/liberty-dev`), which hands the
    /// dev token to a browser on one of the dev project's CORS origins.
    #[arg(long = "dev-login", env = "LIBERTY_DEV_LOGIN", action = ArgAction::Set, default_value_t = false)]
    pub(crate) login: bool,
    /// The dev user's id (`$identity` in grants). Required in dev mode.
    #[arg(long = "dev-user-id", env = "LIBERTY_DEV_USER_ID")]
    pub(crate) user_id: Option<String>,
    /// The dev user's display name. Required in dev mode.
    #[arg(long = "dev-user-name", env = "LIBERTY_DEV_USER_NAME")]
    pub(crate) user_name: Option<String>,
    /// The dev user's e-mail address. Required in dev mode.
    #[arg(long = "dev-user-email", env = "LIBERTY_DEV_USER_EMAIL")]
    pub(crate) user_email: Option<String>,
    /// The dev project: created or updated at start, and the project the
    /// dev token is valid in.
    #[arg(long = "dev-project", env = "LIBERTY_DEV_PROJECT")]
    pub(crate) project: Option<ProjectId>,
    /// Comma-separated feature flags of the dev project (`GET /features`).
    #[arg(
        long = "dev-project-features",
        env = "LIBERTY_DEV_PROJECT_FEATURES",
        value_delimiter = ','
    )]
    pub(crate) project_features: Vec<String>,
}

fn dev_token(text: &str) -> Result<DevToken, DevTokenError> {
    DevToken::new(text.to_owned())
}

/// The variable that gives the dev login secret. Environment only, never a
/// flag: `ps` shows every process's argv to every local user. clap has no
/// environment-only argument, so [`DevConfig::setup`] reads it.
const LOGIN_SECRET_ENV: &str = "LIBERTY_DEV_LOGIN_SECRET";

/// `liberty dev-login-secret`: prints a fresh login secret
/// ([`LoginSecret::generate`], the one generator) for a tool that must know
/// the secret before it starts `serve` with [`LOGIN_SECRET_ENV`]
/// (`cargo xtask dev`, which writes it into the Studio it generates).
pub(crate) fn print_login_secret() -> anyhow::Result<()> {
    use std::io::Write as _;
    writeln!(
        std::io::stdout().lock(),
        "{}",
        LoginSecret::generate().expose()
    )
    .map_err(|error| anyhow::anyhow!("printing the dev login secret: {error}"))
}

/// [`LOGIN_SECRET_ENV`], when set.
fn login_secret_from_env() -> Result<Option<LoginSecret>, DevConfigError> {
    match std::env::var(LOGIN_SECRET_ENV) {
        Ok(text) => LoginSecret::new(text)
            .map(Some)
            .map_err(DevConfigError::Secret),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(DevConfigError::Secret(LoginSecretError::NotUnreserved))
        }
    }
}

/// What the dev flags configure in the API state.
pub(crate) struct DevSetup {
    /// The dev token's authenticator in dev mode.
    pub(crate) dev_token: Option<DevTokenAuthenticator>,
    /// The dev login, when enabled.
    pub(crate) dev_login: Option<DevLogin>,
    /// The dev login's secret, for the login URL the server prints.
    pub(crate) login_secret: Option<LoginSecret>,
    /// The project `serve` upserts at start.
    pub(crate) project: Option<NewProject>,
}

/// Why the dev flags cannot be used. Each message says what to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DevConfigError {
    /// Dev mode without one of the user fields (its variable).
    MissingUser(&'static str),
    /// Dev mode on a non-loopback address.
    PublicBind(SocketAddr),
    /// Dev mode while serving a host suffix outside `localhost`.
    NonLocalSuffix(String),
    /// Project features without a dev project.
    FeaturesWithoutProject,
    /// A login secret without the dev login.
    SecretWithoutLogin,
    /// The given login secret is unusable.
    Secret(LoginSecretError),
    /// The dev user id has the prefix of project-token users, so it could
    /// collide with one.
    ReservedUserId(String),
}

impl std::fmt::Display for DevConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingUser(var) => write!(f, "dev mode (a dev token or the dev login) needs {var}; set it"),
            Self::PublicBind(listen) => write!(
                f,
                "the dev token and dev login let anyone who reaches the server act as the dev \
                 user, so they need a loopback LIBERTY_LISTEN, not {listen}"
            ),
            Self::NonLocalSuffix(suffix) => write!(
                f,
                "the dev token and dev login are only served for localhost hosts, but \
                 LIBERTY_API_SUFFIXES includes {suffix:?}; remove it or leave dev mode off"
            ),
            Self::FeaturesWithoutProject => f.write_str(
                "LIBERTY_DEV_PROJECT_FEATURES needs LIBERTY_DEV_PROJECT, the project they belong to",
            ),
            Self::SecretWithoutLogin => f.write_str(
                "LIBERTY_DEV_LOGIN_SECRET is only used by the dev login; set LIBERTY_DEV_LOGIN=true or remove it",
            ),
            Self::Secret(error) => write!(
                f,
                "{LOGIN_SECRET_ENV}: {error}; unset it to have one generated per start"
            ),
            Self::ReservedUserId(id) => write!(
                f,
                "LIBERTY_DEV_USER_ID {id:?} starts with {TOKEN_USER_PREFIX:?}, which project-token \
                 users have; choose another id"
            ),
        }
    }
}

impl std::error::Error for DevConfigError {}

impl DevConfig {
    /// Checks the flags and [`LOGIN_SECRET_ENV`] against `listen` and the
    /// served host `suffixes`, then builds what they configure.
    pub(crate) fn setup(
        &self,
        listen: SocketAddr,
        suffixes: &[String],
    ) -> Result<DevSetup, DevConfigError> {
        self.setup_with(listen, suffixes, login_secret_from_env()?)
    }

    /// [`DevConfig::setup`] with the login secret `given`.
    fn setup_with(
        &self,
        listen: SocketAddr,
        suffixes: &[String],
        given: Option<LoginSecret>,
    ) -> Result<DevSetup, DevConfigError> {
        let project = self.project.as_ref();
        if project.is_none() && !self.project_features.is_empty() {
            return Err(DevConfigError::FeaturesWithoutProject);
        }
        if given.is_some() && !self.login {
            return Err(DevConfigError::SecretWithoutLogin);
        }
        let new_project = project.map(|id| NewProject {
            features: self.project_features.clone(),
            ..NewProject::in_default_organization(id.clone(), id.to_string())
        });
        let token = match (&self.token, self.login) {
            (None, false) => {
                return Ok(DevSetup {
                    dev_token: None,
                    dev_login: None,
                    login_secret: None,
                    project: new_project,
                });
            }
            (Some(token), _) => token.clone(),
            (None, true) => DevToken::generate(),
        };
        local_only(listen, suffixes)?;
        let projects: BTreeSet<ProjectId> = project.into_iter().cloned().collect();
        let auth = DevTokenAuthenticator::new(&token, self.user()?, projects);
        let login_secret = self
            .login
            .then(|| given.unwrap_or_else(LoginSecret::generate));
        Ok(DevSetup {
            dev_token: Some(auth),
            dev_login: login_secret
                .as_ref()
                .map(|secret| DevLogin::new(token, secret)),
            login_secret,
            project: new_project,
        })
    }

    /// The dev user; every field is required in dev mode.
    fn user(&self) -> Result<User, DevConfigError> {
        let field =
            |value: &Option<String>, var| value.clone().ok_or(DevConfigError::MissingUser(var));
        let id = field(&self.user_id, "LIBERTY_DEV_USER_ID")?;
        if id.starts_with(TOKEN_USER_PREFIX) {
            return Err(DevConfigError::ReservedUserId(id));
        }
        Ok(User::dev(
            id,
            field(&self.user_name, "LIBERTY_DEV_USER_NAME")?,
            field(&self.user_email, "LIBERTY_DEV_USER_EMAIL")?,
            liberty_api::DEV_PROVIDER,
        ))
    }
}

impl DevSetup {
    /// The authenticator `serve` runs: the project tokens of `catalog`
    /// (cached as `limits` says, following `access` when given), with the
    /// dev token checked first in dev mode. Human review: auth.
    pub(crate) fn authenticator(
        &self,
        catalog: Catalog,
        limits: &AuthLimits,
        access: Option<&AccessGenerations>,
    ) -> Arc<TokenAuthenticator<Catalog>> {
        let tokens = TokenAuthenticator::new(catalog, limits);
        let tokens = match access {
            Some(access) => tokens.with_generations(access.clone()),
            None => tokens,
        };
        Arc::new(match &self.dev_token {
            Some(dev) => tokens.with_dev_token(dev.clone()),
            None => tokens,
        })
    }
}

/// The one guard of dev mode: a loopback bind serving only `localhost` hosts.
fn local_only(listen: SocketAddr, suffixes: &[String]) -> Result<(), DevConfigError> {
    if !listen.ip().is_loopback() {
        return Err(DevConfigError::PublicBind(listen));
    }
    match suffixes
        .iter()
        .find(|suffix| HostName::parse(suffix).within(LOCAL_API_SUFFIX).is_none())
    {
        Some(suffix) => Err(DevConfigError::NonLocalSuffix(suffix.clone())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
