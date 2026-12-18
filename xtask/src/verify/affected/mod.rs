//! `verify --affected`: run only what a diff reaches. Changed files map to
//! the crates that own them (cargo metadata), plus every workspace crate
//! that depends on those; the registered suites that exercise an affected
//! crate (`suites::ALL`, the one table of suites) run in `conformance`.
//! Fail safe: a manifest, the lockfile, xtask outside a suite runner, or any
//! path no row claims runs the whole ladder. The full `verify` stays the
//! merge gate.
//!
//! - `changes`: the files a checkout changed against a base revision: committed since the base,
//!   staged, unstaged and untracked.
//! - `graph`: the workspace's crates, the directory each owns, and who depends on whom (normal, dev
//!   and build edges between members, from `cargo metadata`, plus the test reads of
//!   `reads::TEST_READS`).
//! - `load`: the plan of the checkout at `root` against a base revision, printed.
//! - `paths`: what one changed path asks `verify --affected` to run.
//! - `plan`: from changed files to what runs: the crates, the suites, and why.
//! - `reads`: tests that read another crate's files: edges `cargo metadata` cannot show, so `verify
//!   --affected` adds them to the graph.

mod changes;
mod graph;
mod load;
mod paths;
mod plan;
mod reads;

#[cfg(test)]
mod tests;

pub(crate) use load::load;
pub(crate) use plan::{Plan, Scope};
