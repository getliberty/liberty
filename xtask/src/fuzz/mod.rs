//! `cargo xtask fuzz`: working state for the cargo-fuzz targets of `fuzz/`.
//!
//! `fuzz seed` writes each target's seed corpus into `fuzz/corpus/<target>/`
//! (ignored by git), derived from fixtures that already have a home: the
//! queries of the pinned groq-test-suite and the recorded fixtures of
//! `liberty-mendoza` and `liberty-mutate`. Nothing is copied into the
//! repository; re-running it after a fixture changes refreshes the seeds.
//!
//! - `command`: the arguments and dispatch of `cargo xtask fuzz`.
//! - `seeds`: which fixtures seed which target, and writing them.

mod command;
mod seeds;

pub use command::{Args, run};
