//! `cargo xtask bench`: the reference drivers the benchmarks time us
//! against (sharp for the image workloads; Q9 of the M4 plan).
//!
//! Owner of this folder's contents: M4 Task A7. A0 created the module and
//! wired the `bench` command into `main.rs` and `lib.rs`; until A7 lands the
//! command fails and says so.
//!
//! - `command`: the `bench` command: arguments and dispatch.
//! - `reference_sharp`: generates and runs the sharp reference driver into
//!   `target/bench-reference/` (nothing committed in JS).

mod command;
mod reference_sharp;

pub use command::{Args, run};
