//! `cargo xtask oracle`: its arguments and dispatch.

use std::io::Write as _;

use camino::Utf8Path;

use super::probe::{Action, Probe};
use super::{corpus_assets, credentials, probes, record};
use crate::workspace;

/// Arguments of `cargo xtask oracle`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Send the probes to the owner's dev project and write their normalized fixtures
    /// (`conformance/fixtures/oracle/`). Live calls: run only when the owner asks.
    Record {
        /// Record only this probe (repeatable); default: every probe.
        #[arg(long)]
        probe: Vec<String>,
    },
    /// List what `record` would send and run, step by step, in placeholder form.
    /// Offline: reads no credentials and calls nothing.
    Plan {
        /// List only this probe (repeatable); default: every probe.
        #[arg(long)]
        probe: Vec<String>,
    },
    /// Write the migration corpus's generated assets
    /// (`conformance/cli-smoke/fixtures/migration/{images,files}/`).
    Corpus,
}

pub fn run(Args { action }: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    match action {
        Command::Record { probe: names } => {
            let table = selected(&root, &names)?;
            let credentials = credentials::load(&root.join(credentials::FILE))?;
            record::record(&root, &credentials, &table)
        }
        Command::Plan { probe: names } => plan(&selected(&root, &names)?),
        Command::Corpus => corpus_assets::write(&root),
    }
}

/// The probes named in `names`, in table order; every probe when none is
/// named; an error naming the known probes for a name that is not one.
fn selected(root: &Utf8Path, names: &[String]) -> anyhow::Result<Vec<Probe>> {
    let mut table = probes::all(root)?;
    if names.is_empty() {
        return Ok(table);
    }
    if let Some(unknown) = names
        .iter()
        .find(|name| !table.iter().any(|p| p.name == name.as_str()))
    {
        let known: Vec<&str> = table.iter().map(|p| p.name).collect();
        anyhow::bail!("no probe named {unknown}; the probes: {}", known.join(", "));
    }
    table.retain(|p| names.iter().any(|name| name == p.name));
    Ok(table)
}

/// Prints each probe's steps: phase, what it sends or runs, and its note.
fn plan(probes: &[Probe]) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for probe in probes {
        writeln!(
            out,
            "{} (scratch: {:?}): {}",
            probe.name, probe.scratch, probe.settles
        )?;
        for step in &probe.steps {
            let what = match &step.action {
                Action::Http(http) => format!("{:?} {}", http.method, http.path),
                Action::Cli(cli) => format!("sanity {}", cli.sanity.join(" ")),
            };
            writeln!(out, "  {:?}: {what}  # {}", step.phase, step.note)?;
        }
    }
    Ok(())
}
