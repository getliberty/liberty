//! Gathers the [`Facts`] about one worktree: is its work in the base, is
//! its tree clean, and does anything run in it (a verify run or slot of
//! that checkout, or any live process whose working directory is inside).

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::list::Worktree;
use super::owner::owner;
use super::verdict::Facts;
use crate::lock::{Holder, LockFile};
use crate::process::{self, ProcessTable};
use crate::tidy::GitRev;

/// Ignored entries `git worktree remove` may delete: the build output.
const REGENERABLE: &[&str] = &["target/"];

/// One snapshot of the machine's processes and verify slots, shared by
/// every worktree's probe.
pub(super) struct Probe {
    /// This checkout (never removed).
    current: Utf8PathBuf,
    base: GitRev,
    /// Live processes with a working directory: pid, name, cwd.
    processes: Vec<(u32, String, std::path::PathBuf)>,
    slots: Vec<Holder>,
}

impl Probe {
    pub(super) fn new(
        current: &Utf8Path,
        base: &GitRev,
        slots: Vec<Holder>,
    ) -> anyhow::Result<Self> {
        // Resolve once in the caller. In a candidate checkout, HEAD
        // would compare the candidate to itself and always look merged.
        let commit = format!("{base}^{{commit}}");
        let sha = process::output(process::git(current).args(["rev-parse", "--verify", &commit]))?;
        let me = std::process::id();
        let processes = ProcessTable::all_with_cwd()
            .with_cwd()
            .filter(|(pid, _, _)| *pid != me)
            .collect();
        Ok(Self {
            current: canonical(current)?,
            base: sha.trim().parse()?,
            processes,
            slots,
        })
    }

    /// The facts about `worktree`; `is_main` for the repository's first.
    pub(super) fn facts(&self, worktree: &Worktree, is_main: bool) -> anyhow::Result<Facts> {
        let path = canonical(&worktree.path)?;
        let mut facts = Facts {
            is_main,
            is_current: path == self.current,
            ..Facts::default()
        };
        if is_main || facts.is_current || worktree.prunable {
            return Ok(facts);
        }
        facts.merged = match &worktree.head {
            Some(head) => process::output_unless(
                process::git(&path).args(["merge-base", "--is-ancestor", head, self.base.as_str()]),
                1,
            )?
            .is_some(),
            None => false,
        };
        facts.dirty_lines =
            process::output(process::git(&path).args(["status", "--porcelain", "-uall"]))?
                .lines()
                .count();
        facts.ignored = process::output(process::git(&path).args([
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ]))?
        .lines()
        .filter(|entry| !REGENERABLE.contains(entry))
        .take(5)
        .map(str::to_owned)
        .collect();
        facts.lock_owner = worktree.locked.as_deref().map(owner).transpose()?;
        facts.run_holder = self.run_holder(&path)?;
        facts.process_inside = self
            .processes
            .iter()
            .find(|(_, _, cwd)| cwd.starts_with(path.as_std_path()))
            .map(|(pid, name, _)| (*pid, name.clone()));
        Ok(facts)
    }

    /// The holder of the worktree's run lock or of a verify slot it took.
    fn run_holder(&self, path: &Utf8Path) -> anyhow::Result<Option<String>> {
        // Probe only an existing lock: never create files in another checkout.
        let lock = path.join("target/verify.lock");
        if lock.exists()
            && let Some(holder) = LockFile::new(lock).holder()?
        {
            return Ok(Some(holder.to_string()));
        }
        for holder in &self.slots {
            if canonical(&holder.checkout)? == path {
                return Ok(Some(holder.to_string()));
            }
        }
        Ok(None)
    }
}

/// `path` with symlinks resolved (`/var` → `/private/var` on macOS); a path
/// that does not exist is kept as given (it then matches no live checkout).
fn canonical(path: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    if !path.exists() {
        return Ok(path.to_owned());
    }
    path.canonicalize_utf8()
        .with_context(|| format!("resolving {path}"))
}
