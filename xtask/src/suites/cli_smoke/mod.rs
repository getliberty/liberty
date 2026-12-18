//! `cli-smoke` (e2e stage): Liberty-owned end-to-end smoke scenarios driving
//! the unmodified, vendored `@sanity/cli` binary through the interception
//! harness against an in-process Liberty server.
//!
//! - `archive`: export tarball extraction and normalized NDJSON round-trip comparison.
//! - `capture`: values a step's JSON stdout yields for later steps' args and token.
//! - `check`: typed CLI step assertions and configuration validation.
//! - `runner`: starts Liberty, the TLS proxy and Node interception harness, and runs each scenario.
//! - `scenario`: strongly typed TOML scenario definitions, template expansion and validation.
//! - `source`: the `Suite` implementation of `cli-smoke`.
//! - `step`: one CLI invocation of a step, bounded and logged.
//! - `verdict`: typed step assertions (exit code, JSON, stdout/stderr, file and tarball checks).
//! - `workspace`: scratch Sanity CLI project with generated config, fixtures and linked
//!   `node_modules`; the pinned `sanity` binary and how it is run (shared with `oracle record`).

mod archive;
mod capture;
mod check;
mod runner;
mod scenario;
mod source;
mod step;
mod verdict;
mod workspace;

pub use source::CliSmoke;
use source::SUITE_ID;
/// The pinned CLI, shared with the oracle recorder's CLI steps.
pub(crate) use workspace::{RunDirs, cli_env, pinned_sanity_bin, prepare_run_dirs, sanity_command};
