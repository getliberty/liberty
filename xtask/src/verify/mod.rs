//! The verification ladder: runs stages and writes reports.
//!
//! - `affected`: run only what a diff reaches.
//! - `cargo_step`: running `cargo` subcommands as cases of the own-code suites.
//! - `command`: runs the verification ladder.
//! - `failed`: select unexpected cases from the previous reports.
//! - `junit`: reads the `JUnit` report of `cargo nextest run --profile ci` into case results.
//! - `ladder`: climbs the ladder: runs the selected stages in order and judges each one.
//! - `lint`: the `lint` suite.
//! - `runner`: the suites of the ladder (the own-code suites, then every registered upstream suite)
//!   and the referee's check of an upstream suite's results against its discovered cases.
//! - `selection`: which stages and cases a `verify` run covers.
//! - `slots`: the per-repository verify budget.
//! - `summary`: what a run prints about each stage.
//! - `unit`: the `unit` suite: the workspace's own tests via `cargo nextest run --profile ci`, one
//!   case per test from its `JUnit` report.

mod affected;
mod cargo_step;
mod command;
mod failed;
mod junit;
mod ladder;
mod lint;
mod runner;
mod selection;
pub(crate) mod slots;
mod summary;
mod unit;

pub use command::{Args, run};
pub(crate) use runner::own_suites;
pub use runner::{checked_run, ladder};
pub(crate) use slots::holders as slot_holders;
pub use unit::Shard;
