//! Per-repository locks: under the repository's git common dir, which every
//! worktree shares, so they order runs of one clone (another clone of the
//! repository has locks of its own). The verify slots live there too; each
//! user of such a lock owns its name and what a waiting run prints.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::LockFile;
use crate::process;

/// The git common dir of the checkout at `root`: one per repository, shared
/// by all its worktrees.
pub fn common_dir(root: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    let text = process::output(process::git(root).args(["rev-parse", "--git-common-dir"]))
        .context("finding the git common dir for the per-repository locks")?;
    let path = Utf8PathBuf::from(text.trim());
    Ok(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// The per-repository lock called `name` (a file name under
/// [`common_dir`]), as seen from the checkout at `root`.
pub(crate) fn repository_lock(root: &Utf8Path, name: &str) -> anyhow::Result<LockFile> {
    Ok(LockFile::new(common_dir(root)?.join(name)))
}
