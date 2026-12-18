//! `cargo xtask runs`: the verify runs of this machine (agentic/kill-scope).
//! `runs` lists the verify slot holders of every checkout and this
//! checkout's run; `runs stop` interrupts this checkout's run and the
//! children it started (its process group), and nothing else: never kill
//! processes by name.
//!
//! - `command`: `cargo xtask runs [stop [--pid <pid>]]`.
//! - `stop`: which process group `runs stop` may signal: only the run that holds this checkout's
//!   run lock.

mod command;
mod stop;

pub use command::{Args, run};
