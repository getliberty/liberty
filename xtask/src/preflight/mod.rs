//! Checks on this checkout's git state that run before `verify` and `ready`
//! start any stage (agentic-setup-audit-2026-12-04): a half-done merge
//! ([`merge_state`]), a branch behind its integration base ([`behind`]) and
//! a branch that changes paths its task does not own ([`owned`]).
//! Each refuses with a typed reason and the command that fixes it.
//!
//! - `behind`: how far `HEAD` is behind its integration base: commits on the base that the branch
//!   does not contain.
//! - `merge_state`: whether a merge is half done.
//! - `owned`: the owned-paths gate: a branch may change only the paths its task owns.

mod behind;
mod merge_state;
mod owned;

pub use behind::{Behind, behind};
pub use merge_state::{MergeState, Operation, ensure_no_merge_in_progress, merge_state};
pub use owned::{OwnedPaths, check_owned_file};
