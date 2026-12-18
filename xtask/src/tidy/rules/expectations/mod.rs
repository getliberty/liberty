//! `expectations`: the rules on `conformance/expectations/`.
//! - `rule`: the `ExpectationLists` rule;
//! - `files`: which suites may have a list, and stale entries;
//! - `monotonic`: lists only shrink versus the base;
//! - `pins`: which pin changes let a suite's list grow;
//! - `revert`: integrator reverts that restore removed entries (its tests
//!   are `tests.rs`).

mod files;
mod monotonic;
mod pins;
mod revert;
mod rule;
#[cfg(test)]
mod tests;

pub(crate) use rule::ExpectationLists;
