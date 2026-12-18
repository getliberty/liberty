//! Replay: `plan` gives each recorded test its own scratch projects and
//! datasets, `send` sends a request to the in-process server, `verdict`
//! judges the answer and `run` drives the whole replay.
//!
//! - `plan`: the replay plan.
//! - `run`: replaying a plan against a fresh in-process Liberty and judging every request.
//! - `send`: sending one planned request to the run's server and reading what the verdict needs:
//!   the status and, for an error, the body's `error.type`.
//! - `verdict`: when a replayed request passes.

mod plan;
mod run;
mod send;
#[cfg(test)]
mod tests;
mod verdict;

pub(in crate::suites::client_unit) use plan::plan;
pub(in crate::suites::client_unit) use run::{Replayed, replay};
pub(in crate::suites::client_unit) use verdict::NotComparable;
