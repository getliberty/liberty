//! The repository's worktrees, as `git worktree list --porcelain` prints
//! them.

use camino::{Utf8Path, Utf8PathBuf};

use crate::process;

/// One worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Worktree {
    pub(super) path: Utf8PathBuf,
    /// `None` for a bare repository.
    pub(super) head: Option<String>,
    /// `refs/heads/<name>`; `None` when detached.
    pub(super) branch: Option<String>,
    /// `Some(reason)` when locked (the reason may be empty).
    pub(super) locked: Option<String>,
    /// Its directory is gone (`git worktree prune` would drop it).
    pub(super) prunable: bool,
}

/// The worktrees of the repository of `root`; the first is the main one.
pub(super) fn worktrees(root: &Utf8Path) -> anyhow::Result<Vec<Worktree>> {
    let text = process::output(process::git(root).args(["worktree", "list", "--porcelain"]))?;
    parse(&text)
}

fn parse(text: &str) -> anyhow::Result<Vec<Worktree>> {
    let mut all = Vec::new();
    for block in text.split("\n\n").filter(|block| !block.trim().is_empty()) {
        let mut worktree = Worktree {
            path: Utf8PathBuf::new(),
            head: None,
            branch: None,
            locked: None,
            prunable: false,
        };
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => worktree.path = Utf8PathBuf::from(value),
                "HEAD" => worktree.head = Some(value.to_owned()),
                "branch" => worktree.branch = Some(value.to_owned()),
                "locked" => worktree.locked = Some(value.to_owned()),
                "prunable" => worktree.prunable = true,
                // `bare`, `detached`: the absence of HEAD or branch says it.
                _ => {}
            }
        }
        anyhow::ensure!(
            !worktree.path.as_str().is_empty(),
            "`git worktree list --porcelain` printed a block without a path:\n{block}"
        );
        all.push(worktree);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn porcelain_blocks_become_worktrees() {
        let text = "worktree /r\nHEAD aaa\nbranch refs/heads/main\n\n\
                    worktree /r/w1\nHEAD bbb\ndetached\nlocked claude agent (pid 1)\n\n\
                    worktree /gone\nHEAD ccc\nbranch refs/heads/x\nprunable gitdir file points to non-existent location\n";
        let all = parse(text).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].branch.as_deref(), Some("refs/heads/main"));
        assert_eq!(all[1].branch, None);
        assert_eq!(all[1].locked.as_deref(), Some("claude agent (pid 1)"));
        assert!(all[2].prunable);
    }
}
