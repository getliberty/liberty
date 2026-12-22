//! `cargo xtask ready`: the one gate, locally and in CI. On a clean tree it
//! runs the ladder up to `contract` (fmt, clippy, tidy, doc tests, cargo-deny,
//! cargo-shear, typos, nextest, conformance), then fails if the run changed any tracked or
//! untracked file (coverage snapshots, blessed expectations): everything a
//! run produces must be committed. It refuses to start while a merge is in
//! progress ([`preflight`]). `--base` names the revision tidy compares
//! the expectations against; the branch must contain its tip
//! (`git merge <base>` first). `--owned <file>` checks that the branch
//! changes only the paths listed in `file`.

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8PathBuf;

use crate::report::Stage;
use crate::tidy::GitRev;
use crate::verify::Shard;
use crate::{preflight, process, tidy, workspace};

/// Arguments of `cargo xtask ready`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Start on a dirty tree; only files the run itself changes are then
    /// checked. For local iteration, never in CI.
    #[arg(long)]
    allow_dirty: bool,
    /// Run only this stage; repeatable (default: every stage up to
    /// `contract`). CI runs the stages in parallel jobs.
    #[arg(long = "stage", value_enum)]
    stages: Vec<Stage>,
    /// Run only part `N/M` of the unit tests (CI's parallel jobs).
    #[arg(long, value_name = "N/M")]
    shard: Option<Shard>,
    /// The integration branch: tidy compares the expectation lists against
    /// it (default: the merge-base with the branch's upstream, else `main`),
    /// and the run fails unless `HEAD` contains its tip.
    #[arg(long)]
    base: Option<GitRev>,
    /// An owned-paths file (one path or `dir/` per line): fail unless the
    /// branch, since `--base`, changes only those paths.
    #[arg(long, requires = "base")]
    owned: Option<Utf8PathBuf>,
}

pub fn run(
    Args {
        allow_dirty,
        stages,
        shard,
        base,
        owned,
    }: Args,
) -> anyhow::Result<()> {
    let root = workspace::root()?;
    preflight::ensure_no_merge_in_progress(&root)?;
    if let Some(base) = &base {
        let behind = preflight::behind(&root, base)?;
        writeln!(std::io::stdout().lock(), "{behind}")?;
        behind.ensure_up_to_date()?;
    }
    anyhow::ensure!(
        !allow_dirty || owned.is_none(),
        "--owned judges committed work only, so it cannot run with --allow-dirty; \
         commit your changes (or drop it for a local iteration run)"
    );
    if let (Some(file), Some(base)) = (&owned, &base) {
        preflight::check_owned_file(&root, base, file)?;
    }
    let before = tidy::changed_files(&root)?;
    anyhow::ensure!(
        allow_dirty || before.is_empty(),
        "ready needs a clean tree; commit or stash first:\n{}",
        before.join("\n")
    );

    let exe = std::env::current_exe().context("locating the xtask binary")?;
    let mut verify = process::tool(exe);
    verify.arg("verify");
    if stages.is_empty() {
        verify.args(["--up-to", "contract"]);
    }
    for stage in &stages {
        verify.args(["--stage", &stage.name()]);
    }
    if let Some(shard) = &shard {
        verify.args(["--shard", &shard.to_string()]);
    }
    if let Some(base) = &base {
        verify.args(["--base", base.as_str()]);
    }
    process::run(verify.current_dir(&root)).context("verify failed; see its output above")?;

    let changed: Vec<String> = tidy::changed_files(&root)?
        .into_iter()
        .filter(|file| !before.contains(file))
        .collect();
    anyhow::ensure!(
        changed.is_empty(),
        "the run changed files; review and commit them (generated output is never hand-edited):\n{}",
        changed.join("\n")
    );
    Ok(())
}
