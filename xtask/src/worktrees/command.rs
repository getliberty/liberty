//! `cargo xtask worktrees prune --base <branch> [--apply] [--unlock-merged]`.

use std::io::Write as _;

use camino::Utf8Path;

use super::facts::Probe;
use super::list::worktrees;
use super::remove::remove;
use super::verdict::{Judged, Verdict, judge};
use crate::tidy::GitRev;
use crate::{testdb, verify, workspace};

/// Arguments of `cargo xtask worktrees`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Remove worktrees whose work is merged into `--base` and that nobody
    /// uses, with their test Postgres and build output. A dry run unless
    /// `--apply`.
    Prune(PruneArgs),
}

#[derive(Debug, clap::Args)]
struct PruneArgs {
    /// The integration branch a worktree's `HEAD` must be merged into.
    #[arg(long)]
    base: GitRev,
    /// Remove them (default: only list what would be removed and why the
    /// others stay).
    #[arg(long)]
    apply: bool,
    /// Also remove merged worktrees that are locked (`git worktree lock`,
    /// e.g. by an agent session) when the process the lock names is gone;
    /// never one whose lock owner runs, or that is busy or dirty.
    #[arg(long)]
    unlock_merged: bool,
}

pub fn run(Args { action }: Args) -> anyhow::Result<()> {
    let Action::Prune(args) = action;
    let root = workspace::root()?;
    let judged = plan(&root, &args.base, args.unlock_merged)?;
    let mut down = |checkout: &Utf8Path| testdb::down_checkout(&root, checkout);
    prune(&root, &judged, args.apply, &mut down)
}

/// Every worktree of the repository of `root`, judged.
pub(super) fn plan(
    root: &Utf8Path,
    base: &GitRev,
    unlock_merged: bool,
) -> anyhow::Result<Vec<Judged>> {
    let probe = Probe::new(root, base, verify::slot_holders(root)?)?;
    worktrees(root)?
        .iter()
        .enumerate()
        .map(|(index, worktree)| {
            let facts = probe.facts(worktree, index == 0)?;
            Ok(Judged {
                path: worktree.path.clone(),
                verdict: judge(worktree, &facts, unlock_merged),
            })
        })
        .collect()
}

/// Prints the plan; with `apply`, removes what it marks for removal.
pub(super) fn prune(
    root: &Utf8Path,
    judged: &[Judged],
    apply: bool,
    testdb_down: &mut dyn FnMut(&Utf8Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    let mut freed = 0;
    let mut removable = 0;
    for Judged { path, verdict } in judged {
        let unlock = match verdict {
            Verdict::Keep(reason) => {
                writeln!(out, "keep   {path}: {reason}")?;
                continue;
            }
            Verdict::Remove => false,
            Verdict::RemoveUnlocking => true,
        };
        removable += 1;
        if !apply {
            writeln!(out, "remove {path}")?;
            continue;
        }
        let bytes = remove(root, path, unlock, testdb_down)?;
        freed += bytes;
        writeln!(out, "removed {path} ({})", gigabytes(bytes))?;
    }
    if apply {
        writeln!(
            out,
            "removed {removable} worktree(s), freed {}",
            gigabytes(freed)
        )?;
    } else {
        writeln!(
            out,
            "dry run: {removable} worktree(s) to remove; pass --apply to remove them"
        )?;
    }
    Ok(())
}

fn gigabytes(bytes: u64) -> String {
    // Display only: two decimals of a GB.
    let hundredths = bytes / 10_000_000;
    format!("{}.{:02} GB", hundredths / 100, hundredths % 100)
}
