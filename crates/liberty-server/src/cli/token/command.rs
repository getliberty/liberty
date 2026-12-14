//! [`TokenCommand`]: the `liberty token` subcommands and their dispatch.

use clap::Subcommand;

use super::create::{self, CreateConfig};
use super::list::{self, ListConfig};
use super::revoke::{self, RevokeConfig};

/// `liberty token …`.
#[derive(Debug, Subcommand)]
pub(crate) enum TokenCommand {
    /// Create a project token and print it once.
    Create(Box<CreateConfig>),
    /// List a project's tokens (id, label, role, created, last used);
    /// never their secrets.
    List(Box<ListConfig>),
    /// Revoke (delete) a project token.
    #[command(long_about = revoke::long_about())]
    Revoke(Box<RevokeConfig>),
}

/// Runs `liberty token …`.
pub(crate) async fn run(command: TokenCommand) -> anyhow::Result<()> {
    match command {
        TokenCommand::Create(config) => create::run(*config).await,
        TokenCommand::List(config) => list::run(*config).await,
        TokenCommand::Revoke(config) => revoke::run(*config).await,
    }
}
