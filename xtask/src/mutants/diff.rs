//! The branch diff of `--changed`: taken at the merge-base, in a form the
//! user's git config cannot change, refusing untracked target files it would
//! silently leave out, and the files it changes.

use std::io::Write as _;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::targets::Target;
use crate::process as exec;
use crate::tidy::{GitRev, selection_base_warned};

/// The diff of this checkout against `base` (default: [`crate::tidy::selection_base`]),
/// taken at `git merge-base HEAD <base>` so the base's own later commits are
/// not the branch's, written for cargo-mutants under `work`, and the files it
/// changes. An untracked `.rs` file under a `named` target is an error: git
/// leaves it out of the diff, so its mutants would silently go untested.
pub(crate) fn branch_diff(
    root: &Utf8Path,
    base: Option<&GitRev>,
    named: &[&Target],
    work: &Utf8Path,
) -> anyhow::Result<(Utf8PathBuf, Vec<String>)> {
    // Named before the run, like `verify --affected`: a branch without an
    // integration upstream diffs against main, which can reach far more.
    let (base, chosen) = if let Some(rev) = base {
        let at = exec::output(exec::git(root).args(["merge-base", "HEAD", rev.as_str()]))
            .with_context(|| format!("--base {rev}: no merge-base with HEAD"))?;
        (
            at.trim().to_owned(),
            format!("{rev} (--base, at its merge-base)"),
        )
    } else {
        let base = selection_base_warned(root)?;
        let chosen = base.to_string();
        (base.rev.as_str().to_owned(), chosen)
    };
    writeln!(
        std::io::stdout().lock(),
        "mutants --changed against {chosen}"
    )?;
    refuse_untracked(root, named)?;
    let text = exec::output(exec::git(root).args(DIFF).args([base.as_str(), "--"]))?;
    std::fs::create_dir_all(work).with_context(|| format!("creating {work}"))?;
    let path = work.join("changed.diff");
    crate::fs::replace_file(&path, text.as_bytes())?;
    Ok((path, changed_files(&text)))
}

/// `git diff` in the one form [`changed_files`] and cargo-mutants read,
/// whatever the user's config says (external diff tools, `diff.noprefix`,
/// `diff.mnemonicPrefix`, colour).
const DIFF: [&str; 5] = [
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// Fails on an untracked (not ignored) file a `named` target covers.
fn refuse_untracked(root: &Utf8Path, named: &[&Target]) -> anyhow::Result<()> {
    let listed =
        exec::output(exec::git(root).args(["ls-files", "--others", "--exclude-standard"]))?;
    let untracked: Vec<&str> = listed
        .lines()
        .filter(|path| named.iter().any(|target| target.covers(path)))
        .collect();
    if untracked.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "untracked files under a mutation target, which `git diff` leaves out: {}; \
         stage their intent with `git add -N <file>` (or commit them), then rerun",
        untracked.join(", ")
    )
}

/// The files a unified diff changes (its `+++ b/<path>` lines; a deleted
/// file has nothing left to mutate).
pub(crate) fn changed_files(diff: &str) -> Vec<String> {
    diff.lines()
        .filter_map(|line| line.strip_prefix("+++ b/"))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::str::FromStr as _;

    use camino::Utf8PathBuf;

    use super::{branch_diff, changed_files};
    use crate::mutants::targets::{self, TargetId};
    use crate::tidy::GitRev;
    use crate::tidy::git_fixture::Repo;

    const GRANTS: &str = "crates/liberty-auth/src/grants.rs";
    const ACCESS: &str = "crates/liberty-auth/src/access.rs";

    /// `main` with two auth files; branch `feature` changes `GRANTS`, then
    /// `main` moves on and changes `ACCESS`.
    fn forked() -> (Repo, tempfile::TempDir, Utf8PathBuf) {
        let repo = Repo::new("main");
        repo.write(GRANTS, "fn a() {}\n");
        repo.write(ACCESS, "fn b() {}\n");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write(GRANTS, "fn a() { 1; }\n");
        repo.commit();
        repo.git(&["checkout", "-q", "main"]);
        repo.write(ACCESS, "fn b() { 2; }\n");
        repo.commit();
        repo.git(&["checkout", "-q", "feature"]);
        let work = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(work.path().to_owned()).unwrap();
        (repo, work, path)
    }

    fn main_rev() -> GitRev {
        GitRev::from_str("main").unwrap()
    }

    #[test]
    fn a_base_is_diffed_at_its_merge_base_so_its_later_commits_are_not_the_branch() {
        let (repo, _work, work) = forked();
        let named = targets::selected(&[TargetId::Auth]);
        let (_, changed) = branch_diff(repo.root(), Some(&main_rev()), &named, &work).unwrap();
        assert_eq!(changed, [GRANTS]);
    }

    #[test]
    fn the_users_diff_config_cannot_change_the_paths() {
        let (repo, _work, work) = forked();
        repo.git(&["config", "diff.noprefix", "true"]);
        repo.git(&["config", "diff.mnemonicPrefix", "true"]);
        let named = targets::selected(&[TargetId::Auth]);
        let (path, changed) = branch_diff(repo.root(), Some(&main_rev()), &named, &work).unwrap();
        assert_eq!(changed, [GRANTS]);
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains(&format!("--- a/{GRANTS}")), "{text}");
    }

    #[test]
    fn an_untracked_target_file_is_an_error_not_a_silent_skip() {
        let (repo, _work, work) = forked();
        repo.write("crates/liberty-auth/src/fresh.rs", "fn c() {}\n");
        repo.write("notes/scratch.rs", "fn d() {}\n");
        let named = targets::selected(&[TargetId::Auth]);
        let error = branch_diff(repo.root(), Some(&main_rev()), &named, &work)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("crates/liberty-auth/src/fresh.rs"),
            "{error}"
        );
        assert!(error.contains("git add -N"), "{error}");
        assert!(!error.contains("notes/scratch.rs"), "{error}");
        // Not a target of this run: no error.
        let store = targets::selected(&[TargetId::StoreLog]);
        branch_diff(repo.root(), Some(&main_rev()), &store, &work).unwrap();
    }

    #[test]
    fn changed_files_are_the_new_side_of_the_diff() {
        let diff = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n\
                    diff --git a/gone.rs b/gone.rs\n--- a/gone.rs\n+++ /dev/null\n";
        assert_eq!(changed_files(diff), ["x.rs"]);
    }
}
