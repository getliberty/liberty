//! `cargo xtask worktrees prune`: the worktree reaper
//! (agentic/worktree-reaper). [`list`] reads `git worktree list`, [`facts`]
//! probes each worktree (merged into the base, clean, idle), [`verdict`]
//! decides, [`remove`] unlocks, removes it with its `target/` and then drops
//! its test Postgres. A dry run unless `--apply`; a locked worktree is kept
//! unless `--unlock-merged` and its lock's owner ([`owner`]) is gone.
//!
//! - `command`: `cargo xtask worktrees prune --base <branch> [--apply] [--unlock-merged]`.
//! - `facts`: gathers the `Facts` about one worktree.
//! - `list`: the repository's worktrees, as `git worktree list --porcelain` prints them.
//! - `owner`: who holds a worktree lock: the pid (and start time) a lock reason names, checked
//!   against the live processes.
//! - `remove`: removing one judged worktree.
//! - `verdict`: which worktrees `prune` removes: only one whose work is safe in the base and that
//!   nobody uses.

mod command;
mod facts;
mod list;
mod owner;
mod remove;
mod verdict;

#[cfg(test)]
mod tests;

pub use command::{Args, run};
