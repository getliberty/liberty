//! `cargo xtask`: Liberty's development tasks. The binary in `main.rs` only
//! parses the command line ([`cli::Cli`]), which dispatches to the `run`
//! function of one module.

//! ## Modules
//!
//! The verification ladder:
//! - `verify`: the stages and their reports; `ready`: the one gate (locally and in CI).
//! - `suites`: the `Suite` contract and the registered upstream suites.
//! - `upstream`, `fetch`: the pin lock, the fetchers and `cargo xtask fetch`.
//! - `expectations`: the per-suite lists of cases that may fail; `report`: case
//!   results, JSON reports and blessing.
//! - `preflight`: git-state checks before `verify` and `ready`.
//! - `mutants`: mutation testing of the critical modules, judged against a
//!   shrink-only baseline (not part of `verify`: too slow).
//!
//! The local environment:
//! - `dev`, `devenv`, `serve`, `setup`: the local stack and its one definition.
//! - `testdb`: a Postgres of its own per checkout; `intercept`: the TLS
//!   interception harness; `harness`: the in-process server for client suites.
//!
//! Structure and tooling:
//! - `tidy`: repository hygiene and structure rules; `scaffold`: skeletons for
//!   new crates, modules and decisions.
//! - `bench`: the reference drivers for benchmarks; `fuzz`: the seed corpora
//!   of the fuzz targets.
//! - `runs`, `worktrees`, `lock`: this machine's runs, worktree reaper and locks.
//! - `console_schema`: the embedded console's `OpenAPI` contract.
//! - `schema_snapshot`: regenerates the store's generated `schema/current.sql`.
//! - `oracle`: the recorder of hosted-API answers (`conformance/fixtures/oracle/`).
//!
//! Plumbing:
//! - `cleanup`: combining a primary outcome with its cleanup error so neither is dropped.
//! - `cli`: the command line; `process`: every process xtask starts, watches or stops;
//!   `workspace`: locating the workspace; `fs`: shared file-system helpers.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]
pub mod bench;
pub(crate) mod cleanup;
pub mod cli;
mod console_schema;
pub mod dev;
pub mod devenv;
pub mod expectations;
pub mod fetch;
pub mod fs;
pub mod fuzz;
pub mod harness;
pub mod intercept;
pub mod lock;
pub mod mutants;
pub mod oracle;
pub mod preflight;
pub mod process;
pub mod ready;
pub mod report;
pub mod runs;
pub mod scaffold;
pub mod schema_snapshot;
pub mod serve;
pub mod setup;
pub mod suites;
pub mod testdb;
pub mod tidy;
pub mod upstream;
pub mod verify;
pub mod workspace;
pub mod worktrees;
