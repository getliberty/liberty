//! Decision harness for the M2 write path (D* "commit, then sequence" vs
//! fallback A "single writer with lease + fencing epoch") and the document
//! storage layout (L-json / L-text / L-text-shadow).
//!
//! # Architecture
//! `setup` creates a throw-away database per scenario (on a dedicated
//! bench server of `bench.toml`, the native cluster or the container, or
//! with `--server dev` on the shared dev one),
//! applies the store migrations (the only copy of the adopted `commit_txn`
//! and `sequence`) plus the bench's SQL of `sql/` (the layouts under
//! comparison and the A writer), and seeds generated
//! Sanity-shaped documents. `path` runs either write path behind one
//! cluster interface (in-process nodes, each with its own pools). `load`
//! is an open-loop generator; `measure` holds the probe (ack, G5, G4,
//! commit → stamp), the 10 Hz sampler and the deterministic counters
//! (per-backend WAL/fsyncs, rows, round trips). `check` is the parity check
//! (G8) every load step ends with. `claims` turns each §13 claim into a
//! check. `server` drives the bench servers, the conditions of a run and
//! the quiet-machine and storage gates.
//!
//! ## Invariants
//! - Numbers of an invalid run are refused (error): parity failed, a
//!   tailer gap, a sequencer or request error, a pending-age alert, or a
//!   lease takeover nobody planned (`scenarios/step/validity.rs`).
//! - Latency is measured from the scheduled start (no coordinated omission).
//! - With `--certify`, every command starts with the preflight and is
//!   refused on a busy machine or on storage outside `bench.toml`
//!   `[fsync]`; a run on a machine that got busy is discarded; the storage
//!   is measured again at the end and a drift fails the run.
//! - The bench never touches a database it did not create
//!   (`liberty_bench_wp_*`), never runs `ALTER SYSTEM`.
//!
//! ## Testing
//! `cargo run -p write-path --release -- --smoke --server dev all` (10 s per
//! step, numbers discarded). Certifying run (G1b): `--server native server
//! up`, then `--server native --certify --repeat 3 --raw-dir <dir> all`
//! (WPD §12's protocol and its decision rules), then `server down`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![expect(
    clippy::cast_precision_loss,
    reason = "counts and latencies in reports are far below 2^52"
)]

mod check;
mod claims;
mod cli;
mod layout;
mod load;
mod measure;
mod path;
mod report;
mod scenarios;
mod server;
mod setup;

use anyhow::{Context, Result};
use clap::Parser;

use crate::cli::{Bench, Cli, ServerAction};
use crate::report::out;
use crate::scenarios::{Ctx, Restart};
use crate::server::{BenchServer, Platform};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let def = BenchServer::load()?;
    let platform = Platform::of(cli.server, &def)?;
    if let Bench::Server { action } = cli.bench {
        let platform = platform
            .context("`server` manages a dedicated bench server: --server bench or native")?;
        return match action {
            ServerAction::Up => platform.up().await,
            ServerAction::Down => platform.down().await,
            ServerAction::Url => {
                out(&platform.url());
                Ok(())
            }
        };
    }
    let database_url = match &platform {
        Some(platform) => platform.url(),
        None => cli
            .database_url
            .clone()
            .context("--server dev needs DATABASE_URL (`cargo xtask env`)")?,
    };
    let args = cli.run.resolved();
    if args.certify && platform.is_none() {
        anyhow::bail!("--certify needs a dedicated bench server (--server native or bench)");
    }
    let restart = match (&args.restart_cmd, &platform) {
        (Some(cmd), _) => Some(Restart::Shell(cmd.clone())),
        (None, Some(platform)) => Some(Restart::Server(Box::new(platform.clone()))),
        (None, None) => None,
    };
    let ctx = Ctx {
        database_url,
        raw_dir: args.raw_dir.clone(),
        args,
        restart,
        platform,
    };
    out("# Write-path and storage-layout decision harness\n");
    if ctx.args.smoke {
        out(
            "**SMOKE RUN: numbers are printed to show the harness works and must be discarded.**\n",
        );
    }
    scenarios::run(&ctx, &def, &cli.bench).await
}
