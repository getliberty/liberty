//! Which worktrees `prune` removes: only one whose work is safe in the base
//! and that nobody uses. Every other worktree is kept with the reason.

use camino::Utf8PathBuf;

use super::list::Worktree;
use super::owner::LockOwner;

/// What `prune` does with one worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Remove,
    /// Locked (e.g. by a running agent) but otherwise removable: removed
    /// only with `--unlock-merged`.
    RemoveUnlocking,
    Keep(Keep),
}

/// Why a worktree stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Keep {
    /// The main checkout.
    Main,
    /// The checkout running `prune`.
    Current,
    /// Its `HEAD` has commits the base lacks.
    NotMerged,
    /// Its tree has changes (`git status` lines).
    Dirty(usize),
    /// A verify run or slot of this checkout is held (the holder).
    Running(String),
    /// A live process works inside it.
    ProcessInside { pid: u32, name: String },
    /// Ignored files besides the build output, which `git worktree remove`
    /// would delete with it (the first few).
    Ignored(Vec<String>),
    /// Locked, and `--unlock-merged` was not given.
    Locked(String),
    /// Locked by a process that still runs (e.g. the agent session whose
    /// subagent may use it).
    LockOwnerLive { pid: u32, reason: String },
    /// Locked with a reason that names no pid: its owner cannot be checked.
    LockOwnerUnknown(String),
    /// Its directory is gone: `git worktree prune` drops the entry.
    Missing,
}

impl std::fmt::Display for Keep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Main => f.write_str("the main checkout"),
            Self::Current => f.write_str("this checkout"),
            Self::NotMerged => f.write_str("not merged into the base"),
            Self::Dirty(lines) => write!(f, "{lines} uncommitted change(s)"),
            Self::Running(holder) => write!(f, "a run is in progress ({holder})"),
            Self::ProcessInside { pid, name } => {
                write!(f, "process {pid} ({name}) works inside it")
            }
            Self::Ignored(paths) => write!(
                f,
                "ignored files besides target/ would be deleted with it ({}); move or delete them",
                paths.join(", ")
            ),
            Self::LockOwnerLive { pid, reason } => write!(
                f,
                "locked by process {pid}, which still runs ({reason}); it may be in use"
            ),
            Self::LockOwnerUnknown(reason) => write!(
                f,
                "locked ({reason}) by no pid that can be checked; unlock it by hand if it is unused"
            ),
            Self::Locked(reason) => write!(
                f,
                "locked ({reason}); pass --unlock-merged to remove it anyway"
            ),
            Self::Missing => f.write_str("its directory is gone; `git worktree prune` drops it"),
        }
    }
}

/// What is known about one worktree, gathered before judging.
#[derive(Clone, Debug, Default)]
pub(super) struct Facts {
    pub(super) is_main: bool,
    pub(super) is_current: bool,
    pub(super) merged: bool,
    pub(super) dirty_lines: usize,
    pub(super) run_holder: Option<String>,
    pub(super) process_inside: Option<(u32, String)>,
    /// Ignored entries other than the build output.
    pub(super) ignored: Vec<String>,
    /// The lock's owner, checked when the worktree is locked.
    pub(super) lock_owner: Option<LockOwner>,
}

/// The verdict on `worktree`. The order matters: a reason that no flag can
/// override comes first.
pub(super) fn judge(worktree: &Worktree, facts: &Facts, unlock_merged: bool) -> Verdict {
    let keep = if facts.is_main {
        Some(Keep::Main)
    } else if facts.is_current {
        Some(Keep::Current)
    } else if worktree.prunable {
        Some(Keep::Missing)
    } else if !facts.merged {
        Some(Keep::NotMerged)
    } else if facts.dirty_lines > 0 {
        Some(Keep::Dirty(facts.dirty_lines))
    } else if let Some(holder) = &facts.run_holder {
        Some(Keep::Running(holder.clone()))
    } else if let Some((pid, name)) = &facts.process_inside {
        Some(Keep::ProcessInside {
            pid: *pid,
            name: name.clone(),
        })
    } else if !facts.ignored.is_empty() {
        Some(Keep::Ignored(facts.ignored.clone()))
    } else {
        None
    };
    match (keep, &worktree.locked) {
        (Some(keep), _) => Verdict::Keep(keep),
        (None, None) => Verdict::Remove,
        (None, Some(reason)) if !unlock_merged => Verdict::Keep(Keep::Locked(reason.clone())),
        (None, Some(reason)) => match facts.lock_owner {
            Some(LockOwner::Gone { .. }) => Verdict::RemoveUnlocking,
            Some(LockOwner::Live { pid }) => Verdict::Keep(Keep::LockOwnerLive {
                pid,
                reason: reason.clone(),
            }),
            Some(LockOwner::Unchecked { .. } | LockOwner::Unnamed) | None => {
                Verdict::Keep(Keep::LockOwnerUnknown(reason.clone()))
            }
        },
    }
}

/// A worktree with its verdict.
#[derive(Clone, Debug)]
pub(super) struct Judged {
    pub(super) path: Utf8PathBuf,
    pub(super) verdict: Verdict,
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;

    use super::{Facts, Keep, Verdict, judge};
    use crate::worktrees::list::Worktree;
    use crate::worktrees::owner::LockOwner;

    fn worktree(locked: Option<&str>) -> Worktree {
        Worktree {
            path: Utf8PathBuf::from("/w"),
            head: Some("abc".to_owned()),
            branch: Some("refs/heads/w".to_owned()),
            locked: locked.map(str::to_owned),
            prunable: false,
        }
    }

    fn merged() -> Facts {
        Facts {
            merged: true,
            ..Facts::default()
        }
    }

    #[test]
    fn a_merged_clean_idle_worktree_is_removed() {
        assert_eq!(judge(&worktree(None), &merged(), false), Verdict::Remove);
    }

    #[test]
    fn unmerged_dirty_running_and_busy_worktrees_are_kept_even_when_unlocking() {
        let cases = [
            (Facts::default(), Keep::NotMerged),
            (
                Facts {
                    dirty_lines: 2,
                    ..merged()
                },
                Keep::Dirty(2),
            ),
            (
                Facts {
                    run_holder: Some("pid 7".to_owned()),
                    ..merged()
                },
                Keep::Running("pid 7".to_owned()),
            ),
            (
                Facts {
                    process_inside: Some((9, "zsh".to_owned())),
                    ..merged()
                },
                Keep::ProcessInside {
                    pid: 9,
                    name: "zsh".to_owned(),
                },
            ),
        ];
        for (facts, keep) in cases {
            assert_eq!(
                judge(&worktree(Some("agent")), &facts, true),
                Verdict::Keep(keep)
            );
        }
    }

    #[test]
    fn a_locked_worktree_is_unlocked_only_when_its_owner_is_gone() {
        let reason = "claude agent (pid 7)";
        let locked = worktree(Some(reason));
        let owned = |owner| Facts {
            lock_owner: Some(owner),
            ..merged()
        };
        assert_eq!(
            judge(&locked, &owned(LockOwner::Gone { pid: 7 }), false),
            Verdict::Keep(Keep::Locked(reason.to_owned()))
        );
        assert_eq!(
            judge(&locked, &owned(LockOwner::Gone { pid: 7 }), true),
            Verdict::RemoveUnlocking
        );
        assert_eq!(
            judge(&locked, &owned(LockOwner::Live { pid: 7 }), true),
            Verdict::Keep(Keep::LockOwnerLive {
                pid: 7,
                reason: reason.to_owned()
            })
        );
        for unknown in [LockOwner::Unnamed, LockOwner::Unchecked { pid: 7 }] {
            assert_eq!(
                judge(&locked, &owned(unknown), true),
                Verdict::Keep(Keep::LockOwnerUnknown(reason.to_owned()))
            );
        }
    }

    #[test]
    fn ignored_files_besides_the_build_output_keep_it() {
        let facts = Facts {
            ignored: vec![".superpowers/".to_owned()],
            ..merged()
        };
        assert_eq!(
            judge(&worktree(None), &facts, true),
            Verdict::Keep(Keep::Ignored(vec![".superpowers/".to_owned()]))
        );
    }
}
