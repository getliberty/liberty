//! "Who holds this?": the one lock implementation of xtask
//! (agentic/lock-mechanisms). A [`LockFile`] is an exclusive `flock` on a
//! file, so a holder that dies frees it at once, plus a name file recording
//! the [`Holder`] (pid, process group, checkout, command, start time).
//! The test Postgres start lock (`testdb`), the verify slots shared by every
//! worktree of the repository, the per-checkout run lock ([`run_lock`]) and
//! the per-repository Studio e2e lock (owned by `suites::studio_e2e`, a
//! [`repository_lock`]) use it; [`wait_for_any`] is the one way to wait.
//!
//! - `file`: a lock file: an exclusive advisory lock (`flock`) on `<path>`, and the `Holder` in
//!   `<path>.holder.toml`.
//! - `holder`: who holds a lock: written next to the locked file when it is taken, read by whoever
//!   waits for it or lists it.
//! - `machine`: per-repository locks: under the repository's git common dir, which every worktree
//!   shares.
//! - `run`: the run lock: one `verify` at a time per checkout (agentic/checkout-run-lock).
//! - `wait`: waiting for a lock: the one wait of xtask, over one lock file or a set of them.

mod file;
mod holder;
mod machine;
mod run;
mod wait;

pub use file::{Held, LockFile};
pub use holder::Holder;
pub use machine::common_dir;
pub(crate) use machine::repository_lock;
pub use run::{run_lock, take_run_lock};
pub(crate) use wait::{POLL, Report, UNNAMED, WaitPolicy, Waiting, wait_for_any};
