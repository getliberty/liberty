//! Removing one judged worktree: unlock it when asked, measure what it held,
//! `git worktree remove` (which deletes its ignored files, `target/`
//! included, and refuses a dirty tree), and only once that succeeded remove
//! its test Postgres (through the given port, so tests need no Docker).

use anyhow::Context as _;
use camino::Utf8Path;

use crate::process;

/// Removes the worktree at `path` from the repository of `root`; returns
/// the bytes it held.
pub(super) fn remove(
    root: &Utf8Path,
    path: &Utf8Path,
    unlock: bool,
    testdb_down: &mut dyn FnMut(&Utf8Path) -> anyhow::Result<()>,
) -> anyhow::Result<u64> {
    if unlock {
        process::output(process::git(root).args(["worktree", "unlock", path.as_str()]))?;
    }
    let bytes = size(path)?;
    process::output(process::git(root).args(["worktree", "remove", path.as_str()]))?;
    testdb_down(path).with_context(|| {
        format!("{path} is removed, but not its test Postgres; run `cargo xtask testdb prune`")
    })?;
    Ok(bytes)
}

/// The bytes of the files under `path`, symlinks not followed.
fn size(path: &Utf8Path) -> anyhow::Result<u64> {
    let mut total = 0;
    let mut pending = vec![path.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in dir
            .read_dir_utf8()
            .with_context(|| format!("listing {dir}"))?
        {
            let entry = entry.with_context(|| format!("listing {dir}"))?;
            let meta = entry
                .path()
                .symlink_metadata()
                .with_context(|| format!("reading {}", entry.path()))?;
            if meta.is_dir() {
                pending.push(entry.into_path());
            } else {
                total += meta.len();
            }
        }
    }
    Ok(total)
}
