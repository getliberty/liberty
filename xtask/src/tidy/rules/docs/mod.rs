//! Rules over the workspace's Markdown docs.
//!
//! - `commands`: every `cargo xtask …` a doc names in a code span or a code block runs: its
//!   subcommands and its flags exist in `Cli` (clap).
//! - `plan_status`: line 3 of every tracked plan is its status.

mod commands;
mod plan_status;

pub(crate) use commands::DocCommands;
pub(crate) use plan_status::PlanStatus;
