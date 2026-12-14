//! Local operator adapter for human account management (`operator`: the
//! OS supplies the actor id; the management pipeline authorizes, confirms
//! and commits the change with its audit record). Human review: auth and
//! recovery.

use anyhow::Context as _;
use clap::Args;
use liberty_core::{Limits, UserId};
use liberty_manage::{
    Confirm, Handler,
    instance::{GrantAdmin, RevokeAdmin, RevokeSessions},
};
use std::io::Write as _;

use crate::cli::operator;
use crate::database::DatabaseConfig;

#[derive(Debug, Args)]
pub(crate) struct Account {
    /// Exact local user id.
    #[arg(long)]
    user: UserId,
    #[command(flatten)]
    database: DatabaseConfig,
}

#[derive(Debug, Args)]
pub(crate) struct Revoke {
    #[command(flatten)]
    account: Account,
    /// Repeat the exact id of the affected account.
    #[arg(long, value_name = "USER")]
    confirm: UserId,
}

pub(super) async fn grant(Account { user, database }: Account) -> anyhow::Result<()> {
    apply(database, GrantAdmin { user }, None).await
}

pub(super) async fn revoke(config: Revoke) -> anyhow::Result<()> {
    revoke_for(config, |user| RevokeAdmin { user }).await
}

pub(super) fn sessions_help() -> String {
    format!(
        "Revoke every local Studio and Console session for one user. Print the number of \
         newly revoked records, including expired sessions. Cached sessions may remain \
         valid for {:?}. Existing streams can continue until disconnected. This leaves \
         permissions, sign-in methods, API tokens and external OAuth grants unchanged.",
        Limits::DEFAULT.auth.token_cache_ttl
    )
}

pub(super) async fn revoke_sessions(config: Revoke) -> anyhow::Result<()> {
    let count = revoke_for(config, |user| RevokeSessions { user }).await?;
    writeln!(std::io::stdout().lock(), "{count}").context("printing revoked session count")
}

async fn revoke_for<C: Handler>(
    config: Revoke,
    command: impl FnOnce(UserId) -> C,
) -> anyhow::Result<C::Output> {
    let Account { user, database } = config.account;
    apply(
        database,
        command(user),
        Some(Confirm::Typed(config.confirm.to_string())),
    )
    .await
}

async fn apply<C: Handler>(
    database: DatabaseConfig,
    command: C,
    confirm: Option<Confirm>,
) -> anyhow::Result<C::Output> {
    let store = operator::connect(&database).await?;
    operator::apply(&store, command, confirm).await
}
