//! `liberty migrate`: applies the pending schema migrations, creates the
//! first administrator when `LIBERTY_ADMIN_EMAIL` names one, then exits.
//! Human review: auth.

use anyhow::Context as _;
use clap::Args;
use liberty_auth::Password;
use liberty_manage::instance::AdminBootstrap;
use liberty_store::Store;

use crate::cli::operator;
use crate::cli::user::{Account, create_account};
use crate::database::DatabaseConfig;

const PASSWORD: &str = "LIBERTY_ADMIN_PASSWORD";

/// `liberty migrate`.
#[derive(Debug, Args)]
pub(crate) struct Config {
    #[command(flatten)]
    database: DatabaseConfig,
    /// Creates this account as the first instance administrator, with the
    /// password in `LIBERTY_ADMIN_PASSWORD`. Ignored when empty, and once the
    /// instance has an administrator: it never changes an existing password.
    #[arg(long, env = "LIBERTY_ADMIN_EMAIL")]
    admin_email: Option<String>,
}

/// Applies every pending migration of this binary's schema.
pub(crate) async fn run(config: Config) -> anyhow::Result<()> {
    let store = config.database.connect().await?;
    store.migrate().await.context("migration failed")?;
    tracing::info!("database schema is current");
    match config.admin_email.as_deref().map(str::trim) {
        None | Some("") => Ok(()),
        Some(email) => first_administrator(&store, email)
            .await
            .context("cannot create the first administrator"),
    }
}

async fn first_administrator(store: &Store, email: &str) -> anyhow::Result<()> {
    let access = store.access();
    if access.instance_admins().any_exists().await? {
        return Ok(());
    }
    // An account without the grant is what an interrupted first run leaves.
    let user = if let Some(user) = access.users().find_by_email(email).await? {
        if user.disabled_at.is_some() {
            tracing::warn!(user_id = %user.id, "not granted: the account is disabled");
            return Ok(());
        }
        user.id
    } else {
        let password = std::env::var(PASSWORD).with_context(|| format!("set {PASSWORD}"))?;
        let password =
            Password::new(password).with_context(|| format!("{PASSWORD} must not be empty"))?;
        let account = Account {
            id: None,
            email,
            name: email.split('@').next().unwrap_or(email),
        };
        create_account(store, account, password).await?.id
    };
    let command = AdminBootstrap {
        user,
        organization: None,
    };
    let done = operator::apply(store, command, None).await?;
    tracing::info!(user_id = %done.user_id, "first administrator created");
    Ok(())
}
