//! `cargo xtask new <kind>`: writes tidy-clean skeletons from the templates in
//! `templates/`, so agents generate structure instead of
//! inventing it.
//!
//! - `audit_row`: a row skeleton at the end of the doc's last audit table, with an `<area>/<slug>`
//!   id (the title, slugified) that no audit doc uses yet.
//! - `command`: scaffolds, then runs tidy on the result and fails on any error, printing what to
//!   fix.
//! - `decision`: a dated decision record.
//! - `file`: writing scaffold output: names are checked, new files never overwrite, and `mod` lines
//!   go into an existing table of contents in sorted position.
//! - `krate`: a crate plus its row in the allowed-deps table of the root
//!   `Cargo.toml`.
//! - `module`: one file with a test-module stub, declared in its parent table of contents (`lib.rs`
//!   or `<area>/mod.rs`, created when missing).
//! - `tidy_clean`: every scaffold kind, applied to a throwaway workspace, leaves tidy with zero
//!   errors and rustfmt with nothing to change.

mod audit_row;
mod command;
mod decision;
mod file;
mod krate;
mod module;
#[cfg(test)]
mod tidy_clean;

pub use command::{Args, run};
