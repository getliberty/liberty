//! The `liberty` binary: `serve`, `console`, `mcp`, `migrate`, `seed`, `shadow`, `assets`, `import`, `import-check`, `import-compare`, `token`, `user`,
//! `member`, `role`, `key`, `sanity`, `env` and `dev-login-secret`.
//!
//! # Architecture
//!
//! The top of the dependency graph: nothing depends on it. It parses the
//! command line, wires the library crates together (store, auth, api,
//! assets), builds outbound clients and runs one command. HTTP routes and
//! storage remain in the libraries. Configuration is typed and read once at
//! startup through clap (flags plus `LIBERTY_*` environment variables,
//! and the standard `OTEL_*` ones for telemetry export;
//! `LIBERTY_DEV_LOGIN_SECRET` is environment-only, read by
//! `config/bootstrap.rs`). Local MCP reads its bearer only from the
//! environment and reserves stdout for protocol messages.
//!
//! ## Invariants
//!
//! - **Architecture Invariant:** one config path: every setting is a clap
//!   flag with its `LIBERTY_*` variable, or its standard OpenTelemetry
//!   variable (`OTEL_*`, `config/telemetry.rs`), read once at startup. (review)
//! - **Architecture Invariant:** only `liberty-otel`, this crate and xtask
//!   depend on OpenTelemetry, and this crate is the only one that exports;
//!   the API records and propagates through its `Recorder` and
//!   `Propagation` ports (`telemetry/`). (`.config/deny.toml` `[bans]`)
//! - **Architecture Invariant:** `serve` refuses a database whose schema is
//!   not this binary's. (review)
//! - **Architecture Invariant:** the API state is built only through
//!   `liberty_api::AppState::builder` (`config/serve.rs`). (review)
//!
//! ## API boundary
//!
//! A binary: no public items. Its interface is the command line
//! (`liberty --help`).
//!
//! ## Testing
//!
//! Narrowest loop: `cargo nextest run -p liberty-server -E 'test(<name>)'`.
//! Unit tests sit next to each module; `tests/it` runs the built binary.
//!
//! ## Modules
//!
//! - `cli`: one file per command (`serve`, `console`, `mcp`, `migrate`, `seed`, `shadow`, `import`, `import-check`, `import-compare`, `token`, `user`,
//!   `member`, `role`, `sanity`, `assets`).
//! - `command`: the subcommands and which `cli` module runs each, logging
//!   where that command needs.
//! - `config`: `serve`'s typed flags per concern (serve, connections, CORS,
//!   lifetime, bootstrap).
//! - `database`: the database flags `serve` and `migrate` share.
//! - `host_memory`: the host's memory, which the memory budgets are sized
//!   from.
//! - `metrics_reader`: on-demand runtime metrics adapter for `instance.metrics`.
//! - `runtime`: the thread flags and the host's CPUs, which the Tokio
//!   runtime is built from before any command runs.
//! - `background`: background tasks started next to the listener.
//! - `shutdown`: the SIGINT and SIGTERM handlers `serve` installs first.
//! - `telemetry`: the log subscriber, OTLP export of spans, metrics and
//!   logs, and the API's recording port over OpenTelemetry; the tuned span
//!   layer and W3C propagation come from `liberty-otel`.
//! - `oidc`: the HTTPS client for the Studio identity provider.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod background;
mod cli;
mod command;
mod config;
mod database;
mod host_memory;
mod metrics_reader;
mod mirror;
mod oidc;
mod runtime;
mod shutdown;
mod telemetry;

use std::process::ExitCode;

use clap::Parser;

use crate::command::{Command, dispatch};
use crate::runtime::{Exit, HostCpus, ThreadFlags, Threads};
use crate::telemetry::{DEFAULT_FILTER, LogFormat, Logging};

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Liberty: a Sanity-compatible Content Lake.
#[derive(Debug, Parser)]
#[command(name = "liberty", version)]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "LIBERTY_LOG_FORMAT",
        value_enum,
        default_value_t = LogFormat::Text,
        help = format!(
            "How log lines are written to stdout: `text` for people, `json` for log \
             pipelines. `RUST_LOG` filters them (default: `{DEFAULT_FILTER}`)"
        )
    )]
    log_format: LogFormat,
    #[command(flatten)]
    threads: ThreadFlags,
    #[command(subcommand)]
    command: Command,
}

/// Parses the command line, then runs the command on a runtime sized from
/// the host (`runtime`).
fn main() -> Exit {
    let cli = Cli::parse();
    let threads = Threads::for_host(HostCpus::detect(), cli.command.read_pool(), &cli.threads);
    threads.block_on(run(cli, threads))
}

async fn run(cli: Cli, threads: Threads) -> anyhow::Result<ExitCode> {
    let rust_log = std::env::var_os("RUST_LOG").filter(|value| !value.is_empty());
    let logging = Logging::new(cli.log_format, rust_log)?;
    // Boxed: every command's configuration lives in this one future.
    Box::pin(dispatch(cli.command, logging, threads)).await
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn cli_command_tree_is_consistent() {
        super::Cli::command().debug_assert();
    }
}
