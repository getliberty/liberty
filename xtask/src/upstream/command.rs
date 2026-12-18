//! `cargo xtask upstream`: inspects and bumps pinned upstream suites.

use std::io::Write as _;

use super::{SuiteLock, latest};
use crate::workspace;

/// Arguments of `cargo xtask upstream`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Compare every pinned suite with its newest upstream revision.
    Status(StatusArgs),
    /// Move a pinned suite to a newer upstream revision, recording the
    /// checksum of its release asset.
    Bump(BumpArgs),
}

#[derive(Debug, clap::Args)]
struct StatusArgs {}

#[derive(Debug, clap::Args)]
struct BumpArgs {}

pub fn run(Args { command }: Args) -> anyhow::Result<()> {
    match command {
        Command::Status(StatusArgs {}) => status(),
        Command::Bump(BumpArgs {}) => {
            anyhow::bail!("`cargo xtask upstream bump` is not implemented")
        }
    }
}

/// Prints, per pinned suite, its pin and the newest upstream revision.
fn status() -> anyhow::Result<()> {
    let lock = SuiteLock::load(&workspace::root()?)?;
    let mut out = std::io::stdout().lock();
    for (id, pin) in &lock.suites {
        let newest = latest(pin)?;
        let state = if newest == pin.rev.as_str() {
            "up to date"
        } else {
            "behind"
        };
        writeln!(out, "{id}: pinned {}, newest {newest} ({state})", pin.rev)?;
    }
    Ok(())
}
