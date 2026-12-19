//! The GROQ queries of the brief, hand-compiled to the SQL a pushdown planner would emit,
//! and the benchmark harness that runs them single-connection and concurrently.
//!
//! - `sql`: the queries and their SQL; `run`: one query once; `recheck`:
//!   the Rust re-check of Q2b; `bench`: the timed harness; `phases`: the
//!   report's query section.

mod bench;
mod phases;
mod recheck;
mod run;
mod sql;

pub(crate) use phases::run_queries;
