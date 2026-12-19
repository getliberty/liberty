//! `cargo xtask fuzz`: its arguments and dispatch.

use std::io::Write as _;

use super::seeds;
use crate::suites::RunContext;
use crate::workspace;

/// Arguments of `cargo xtask fuzz`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Write the seed corpora of the fuzz targets (`fuzz/corpus/<target>/`) from the fixtures.
    Seed,
}

pub fn run(Args { action }: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    match action {
        Action::Seed => {
            let ctx = RunContext::new(&root)?;
            let mut out = std::io::stdout().lock();
            for corpus in seeds::corpora(&ctx)? {
                let written = corpus.write(&root)?;
                writeln!(out, "{}: {written} seeds", corpus.target)?;
            }
        }
    }
    Ok(())
}
