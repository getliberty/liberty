//! Is a merge half done? An operation's head ref (`MERGE_HEAD`, …), unmerged
//! paths in the index, or conflict markers left in tracked files all mean a
//! run would test a broken tree and burn minutes for nothing.

use camino::Utf8Path;

use crate::process;

/// A git operation that stops halfway on a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Operation {
    const ALL: [Self; 4] = [Self::Merge, Self::Rebase, Self::CherryPick, Self::Revert];

    /// The ref git keeps while the operation is in progress.
    fn head_ref(self) -> &'static str {
        match self {
            Self::Merge => "MERGE_HEAD",
            Self::Rebase => "REBASE_HEAD",
            Self::CherryPick => "CHERRY_PICK_HEAD",
            Self::Revert => "REVERT_HEAD",
        }
    }

    /// The git subcommand, for `git <it> --abort`.
    fn command(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }
}

/// The merge state of a checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeState {
    Clean,
    /// An operation is in progress (its head ref exists).
    InProgress(Operation),
    /// A rebase is stopped with no `REBASE_HEAD` (at an `edit`, `break` or
    /// failed `exec`): its state directory exists.
    RebaseStopped(String),
    /// The index holds unmerged paths.
    Unmerged(Vec<String>),
    /// Tracked files hold conflict markers (`path:line`).
    Markers(Vec<String>),
}

impl std::fmt::Display for MergeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Clean => f.write_str("no merge in progress"),
            Self::InProgress(op) => write!(
                f,
                "a {cmd} is in progress ({head}); resolve the conflicts and commit \
                 (or `git {cmd} --continue`), or `git {cmd} --abort`, then re-run",
                cmd = op.command(),
                head = op.head_ref(),
            ),
            Self::RebaseStopped(dir) => write!(
                f,
                "a rebase is stopped ({dir}); finish it with `git rebase --continue`, or \
                 `git rebase --abort`, then re-run"
            ),
            Self::Unmerged(paths) => write!(
                f,
                "the index holds unmerged paths; resolve them and `git add` them, then re-run:\n{}",
                paths.join("\n")
            ),
            Self::Markers(sites) => write!(
                f,
                "tracked files hold conflict markers; resolve them, then re-run:\n{}",
                sites.join("\n")
            ),
        }
    }
}

/// The state directories of a rebase (merge and apply backends); they exist
/// for as long as the rebase is, also where no `REBASE_HEAD` is written.
const REBASE_DIRS: [&str; 2] = ["rebase-merge", "rebase-apply"];

/// The merge state of the checkout at `root`.
pub fn merge_state(root: &Utf8Path) -> anyhow::Result<MergeState> {
    for op in Operation::ALL {
        let head = process::output_unless(
            process::git(root).args(["rev-parse", "-q", "--verify", op.head_ref()]),
            1,
        )?;
        if head.is_some() {
            return Ok(MergeState::InProgress(op));
        }
    }
    for dir in REBASE_DIRS {
        let path = process::output(process::git(root).args(["rev-parse", "--git-path", dir]))?;
        let path = root.join(path.trim());
        if path.is_dir() {
            return Ok(MergeState::RebaseStopped(format!("{dir}/")));
        }
    }
    let unmerged = lines(&process::output(process::git(root).args([
        "diff",
        "--name-only",
        "--diff-filter=U",
    ]))?);
    if !unmerged.is_empty() {
        return Ok(MergeState::Unmerged(unmerged));
    }
    // What `git diff --check` reports as a conflict marker: seven `<` or
    // `>` at the start of a line, then a space or the line's end.
    let markers = process::output_unless(
        process::git(root).args(["grep", "-n", "-I", "-E", "^(<<<<<<<|>>>>>>>)( |$)"]),
        1,
    )?;
    Ok(match markers.as_deref().map(lines) {
        Some(sites) if !sites.is_empty() => MergeState::Markers(sites),
        _ => MergeState::Clean,
    })
}

/// Fails unless `root` is a checkout with no merge, rebase, cherry-pick or
/// revert in progress and no conflict markers in tracked files.
pub fn ensure_no_merge_in_progress(root: &Utf8Path) -> anyhow::Result<()> {
    match merge_state(root)? {
        MergeState::Clean => Ok(()),
        refused => anyhow::bail!("{refused}"),
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::{MergeState, Operation, merge_state};
    use crate::tidy::git_fixture::Repo;

    #[test]
    fn a_committed_tree_is_clean() {
        let repo = Repo::new("main");
        repo.write("a.txt", "one\n");
        repo.commit();
        assert_eq!(merge_state(repo.root()).unwrap(), MergeState::Clean);
    }

    #[test]
    fn a_conflicted_merge_is_in_progress_and_names_the_abort() {
        let repo = Repo::new("main");
        repo.write("a.txt", "base\n");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "side"]);
        repo.write("a.txt", "side\n");
        repo.commit();
        repo.git(&["checkout", "-q", "main"]);
        repo.write("a.txt", "main\n");
        repo.commit();
        let merge = crate::process::output(repo.command().args(["merge", "side"]));
        assert!(merge.is_err(), "the merge conflicts");
        let state = merge_state(repo.root()).unwrap();
        assert_eq!(state, MergeState::InProgress(Operation::Merge));
        assert!(state.to_string().contains("`git merge --abort`"), "{state}");
    }

    #[test]
    fn a_rebase_stopped_without_a_conflict_is_in_progress() {
        let repo = Repo::new("main");
        repo.write("a.txt", "one\n");
        repo.commit();
        repo.write("a.txt", "two\n");
        repo.commit();
        // A failed `exec` stops the rebase with no REBASE_HEAD, as `break` does.
        let rebase =
            crate::process::output(repo.command().args(["rebase", "--exec", "false", "HEAD~1"]));
        assert!(rebase.is_err(), "the exec fails and the rebase stops");
        let state = merge_state(repo.root()).unwrap();
        assert_eq!(state, MergeState::RebaseStopped("rebase-merge/".to_owned()));
        assert!(
            state.to_string().contains("`git rebase --abort`"),
            "{state}"
        );
    }

    #[test]
    fn committed_conflict_markers_are_found_with_their_line() {
        let repo = Repo::new("main");
        repo.write("a.txt", "ok\n<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> side\n");
        repo.commit();
        let MergeState::Markers(sites) = merge_state(repo.root()).unwrap() else {
            panic!("markers expected");
        };
        assert_eq!(sites, ["a.txt:2:<<<<<<< HEAD", "a.txt:6:>>>>>>> side"]);
    }

    #[test]
    fn a_marker_inside_a_line_is_not_a_conflict() {
        let repo = Repo::new("main");
        repo.write("a.md", "scan for `<<<<<<< ` at a line start\n");
        repo.commit();
        assert_eq!(merge_state(repo.root()).unwrap(), MergeState::Clean);
    }
}
