//! Every process xtask starts, watches or stops: the one home for running
//! external tools and child process trees, for asking whether a recorded
//! process still runs, and for reading xtask's own environment.
//!
//! - `command`: running an external tool to completion ([`tool`], [`git`], [`cargo`], then
//!   [`run`], [`output`] or [`capture`]), with errors that name the command.
//! - `env`: reading a variable of this process's environment ([`env_var`]).
//! - `interrupt`: Ctrl-C scoped to one run of child process groups.
//! - `port`: whether something listens on a TCP address.
//! - `table`: one snapshot of the machine's processes, and pid-plus-start-time liveness.
//! - `tree`: a child process tree bounded by a time budget and a Ctrl-C, stopped with all its
//!   descendants.

mod command;
mod env;
mod interrupt;
mod port;
mod table;
mod tree;

pub(crate) use command::{
    capture, cargo, git, output, output_unless, run, run_quiet, run_status, run_with_stdin, tool,
};
pub(crate) use env::var as env_var;
pub(crate) use interrupt::{interrupt_scope, interrupted};
pub(crate) use port::listening;
pub(crate) use table::{ProcessTable, Running};
pub(crate) use tree::{Exit, child, run_bounded, spawn_group, terminate_tree};

#[cfg(test)]
mod tests;
