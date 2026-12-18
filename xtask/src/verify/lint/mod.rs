//! The `lint` suite: fmt, clippy (with the baseline), tidy (in-process), doc
//! tests, cargo-deny (licences, advisories, bans, sources), cargo-shear
//! (unused dependencies) and typos, one case each. A step that cannot run
//! (e.g. a tool not installed) is that case's `Error`; the others still run.
//! Tidy and cargo-shear warnings are printed, never dropped. Under
//! `verify --affected` fmt, clippy and doc tests cover the affected crates,
//! cargo-shear the workspace when a crate is affected, tidy and typos the
//! changed files, and cargo-deny is left out: a scoped plan changed no
//! manifest (a manifest change runs everything).
//!
//! - `clippy`: the `lint:clippy` case.
//! - `shear`: the `lint:shear` case: cargo-shear finds unused, misplaced and unused workspace
//!   dependencies in every member, target and cfg branch, from the source alone (no build).
//! - `suite`: the `lint` suite itself: which steps run, in full or under `verify --affected`, and
//!   the tidy and typos cases.

mod clippy;
mod shear;
mod suite;

pub(super) use suite::{Lint, SUITE};
