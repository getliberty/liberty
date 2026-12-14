//! `liberty hook allow-network add|remove|list`: the instance's webhook
//! network allowlist (deploy/README.md "Webhook network allowlist"),
//! through the management pipeline as the local operator
//! (`hook.allow_network`, `hook.remove_network`, `hook.list_networks`;
//! offered on this CLI only). `add` and `remove` print
//! `<cidr>\t<added|removed|unchanged>`; `list` prints one CIDR per line,
//! a catch-all stored before `add` refused one included, so it can be
//! found and removed ([`REMOVE_NETWORK`], which `serve` names when it
//! refuses to start over one). Human review: the SSRF guard.

use std::io::Write as _;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_manage::hooks::{AllowNetwork, ListNetworks, RemoveNetwork};

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// The command that takes a network out of the allowlist, as an operator
/// types it (pinned to the subcommands below by a test).
pub(crate) const REMOVE_NETWORK: &str = "liberty hook allow-network remove";

/// `liberty hook …`.
#[derive(Debug, Subcommand)]
pub(crate) enum HookCommand {
    /// Manage the networks webhooks may reach although they are not public
    /// (the whole instance's, not one project's).
    #[command(subcommand)]
    AllowNetwork(NetworkCommand),
}

/// `liberty hook allow-network …`.
#[derive(Debug, Subcommand)]
pub(crate) enum NetworkCommand {
    /// Let webhooks reach a network that is not public (refuses one that
    /// holds every address).
    Add(NetworkConfig),
    /// Take a network out of the allowlist.
    Remove(NetworkConfig),
    /// Print the allowed networks, one CIDR per line.
    List(DatabaseConfig),
}

/// Flags of `liberty hook allow-network add|remove`.
#[derive(Debug, Clone, Args)]
pub(crate) struct NetworkConfig {
    /// The network, in CIDR notation (`10.0.0.0/8`, `fd00::/8`).
    pub(crate) cidr: String,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty hook …`.
pub(crate) async fn run(command: HookCommand) -> anyhow::Result<()> {
    let HookCommand::AllowNetwork(command) = command;
    let mut out = std::io::stdout().lock();
    match command {
        NetworkCommand::Add(config) => {
            let store = operator::connect(&config.database).await?;
            let cidr = config.cidr;
            let done = operator::apply(&store, AllowNetwork { cidr }, None)
                .await
                .context("cannot allow the network")?;
            let changed = if done.added { "added" } else { "unchanged" };
            writeln!(out, "{}\t{changed}", done.cidr)
        }
        NetworkCommand::Remove(config) => {
            let store = operator::connect(&config.database).await?;
            let cidr = config.cidr;
            let done = operator::apply(&store, RemoveNetwork { cidr }, None)
                .await
                .context("cannot remove the network")?;
            let changed = if done.removed { "removed" } else { "unchanged" };
            writeln!(out, "{}\t{changed}", done.cidr)
        }
        NetworkCommand::List(database) => {
            let store = operator::connect(&database).await?;
            let networks = operator::apply(&store, ListNetworks {}, None)
                .await
                .context("cannot list the allowed networks")?;
            networks.iter().try_for_each(|cidr| writeln!(out, "{cidr}"))
        }
    }
    .context("printing the allowlist")
}

#[cfg(test)]
mod tests {
    use clap::{Command, Subcommand as _};

    use super::{HookCommand, REMOVE_NETWORK};

    #[test]
    fn the_remove_command_is_spelled_as_the_cli_parses_it() {
        let words: Vec<&str> = REMOVE_NETWORK.split(' ').collect();
        let ["liberty", "hook", group, action] = words[..] else {
            panic!("{REMOVE_NETWORK}");
        };
        let hook = HookCommand::augment_subcommands(Command::new("hook"));
        let found = hook
            .find_subcommand(group)
            .and_then(|group| group.find_subcommand(action));
        assert!(found.is_some(), "{REMOVE_NETWORK}");
    }
}
