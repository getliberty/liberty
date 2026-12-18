//! What the model reads besides the sources: the working tree's data files
//! ([`Files`]), git history ([`History`]), the expectations lists and the
//! upstream lock ([`Lists`], [`Lock`]), the suite checkouts ([`Checkout`])
//! and the code's clones ([`Duplicate`]). Each is read on first use and
//! shared by every rule.
//!
//! - `checkouts`: the upstream suite checkouts and the cases each pins, discovered once per run for
//!   every rule that needs them (`expectations` for stale entries, `suite-leak` for the ids product
//!   code may not name).
//! - `clones`: the clones in the workspace's code, as the pinned jscpd finds them; the one home of
//!   the `near-duplicate` calibration.
//! - `files`: the workspace's data files (lists, the lock, the fact registry, configs) as the rules
//!   read them.
//! - `history`: git history as the rules read it.
//! - `lists`: the conformance data the rules share.

pub(in crate::tidy::model) mod checkouts;
pub(in crate::tidy::model) mod clones;
mod files;
mod history;
mod lists;

pub(crate) use checkouts::Checkout;
pub(crate) use clones::{Duplicate, Likeness, SCANNED as CLONE_SCAN, Span};
pub(crate) use files::Files;
pub(crate) use history::History;
pub(crate) use lists::{Lists, Lock, list_path, lists_at};
