//! Git checkouts of a pinned commit, and the commit of a remote's `HEAD`.

use anyhow::{Context as _, bail};
use camino::Utf8Path;

use crate::process;
use crate::upstream::Revision;

/// Shallow-fetches commit `rev` of `repo` into `dir` and checks it out
/// (detached). A checkout already at `rev` is left untouched.
pub(super) fn checkout(repo: &str, rev: &Revision, dir: &Utf8Path) -> anyhow::Result<()> {
    let rev = rev.as_str();
    if dir.join(".git").exists() {
        if head(dir)? == rev {
            return Ok(());
        }
    } else {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
        git(dir, &["init", "--quiet"])?;
    }
    let remote = remote_url(repo);
    git(dir, &["fetch", "--quiet", "--depth", "1", &remote, rev])?;
    git(dir, &["checkout", "--quiet", "--detach", "FETCH_HEAD"])?;
    let checked_out = head(dir)?;
    if checked_out != rev {
        bail!("{dir} is at {checked_out} after fetching {rev}");
    }
    Ok(())
}

/// The commit `HEAD` of `repo` points at.
pub(super) fn remote_head(repo: &str) -> anyhow::Result<String> {
    let output = git(
        Utf8Path::new("."),
        &["ls-remote", &remote_url(repo), "HEAD"],
    )?;
    output
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .with_context(|| format!("`git ls-remote` of {repo} returned no HEAD"))
}

fn remote_url(repo: &str) -> String {
    format!("https://github.com/{repo}.git")
}

fn head(dir: &Utf8Path) -> anyhow::Result<String> {
    git(dir, &["rev-parse", "HEAD"])
}

/// Runs git in `dir` and returns its trimmed stdout.
fn git(dir: &Utf8Path, args: &[&str]) -> anyhow::Result<String> {
    Ok(process::output(process::git(dir).args(args))?
        .trim()
        .to_owned())
}
