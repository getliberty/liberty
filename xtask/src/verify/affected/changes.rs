//! The files a checkout changed against a base revision: committed since
//! the base, staged, unstaged and untracked.

use std::collections::BTreeSet;

use camino::Utf8Path;

use crate::process;
use crate::tidy::{self, GitRev};

/// Every path that differs from `base`, relative to `root`, sorted. Deleted
/// files are included: a deletion affects its crate too.
pub(super) fn changed_files(root: &Utf8Path, base: &GitRev) -> anyhow::Result<Vec<String>> {
    let diff = process::output(process::git(root).args([
        "diff",
        "--name-only",
        "--no-renames",
        base.as_str(),
        "--",
    ]))?;
    let mut files: BTreeSet<String> = diff.lines().map(str::to_owned).collect();
    files.extend(tidy::changed_files(root)?);
    Ok(files.into_iter().filter(|f| !f.is_empty()).collect())
}
