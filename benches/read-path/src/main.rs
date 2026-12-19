//! Read-path benchmarks (M1 task R6): doc by id, Studio lists and filtered
//! lists at 1M documents, one connection and 32 concurrent, through HTTP
//! (the real router in-process) and through `PgSource`.
//!
//! `cargo run --release -p read-path` creates the database
//! `liberty_bench_read_path` next to the one `DATABASE_URL` names (the dev
//! Postgres), loads `--docs` documents (default 1,000,000) through
//! `Store::import`, checks parity (pushdown on = off; HTTP = store), counts
//! statements, rows and allocations per request, times every workload, prints
//! a markdown report, drops the database, and saves the report under
//! `docs/spikes/` only when the machine was quiet (load below 1.0).
//! `--docs 10000 --runs 100` is the smoke size. Every run loads afresh (a
//! database kept with `--keep`, or left by an interrupted run, is dropped by
//! the next one), so the "no index" runs never see a previous run's indexes.
//! Ctrl-C and SIGTERM drop the database too, unless `--keep`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "benchmark: counts and latencies are far below the lossy ranges"
)]

mod direct;
mod gate;
mod http;
mod load;
mod measure;
mod parity;
mod report;
mod run;
mod unindexed;
mod workloads;

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use clap::Parser;
use liberty_store::PushdownMode;

use crate::load::{Database, admin_pool, open_store};
use crate::report::{Load, Saved, save_if_quiet};
use crate::run::{Env, Settings, run};

/// The benchmark's instrumented allocator (counters report allocations per request).
#[global_allocator]
static ALLOCATOR: &gate::counters::Allocator = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Wait before the baseline reading, so a just-finished build or the
/// start of this process is not read as load.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);

/// Pool size of the stores: production's default.
const POOL: u32 = 32;

#[derive(Parser)]
struct Args {
    /// The dev Postgres (any database on it; the benchmark makes its own).
    #[arg(long, env = "DATABASE_URL")]
    url: String,
    /// The benchmark's database: created, and dropped unless `--keep`.
    #[arg(long, default_value = "liberty_bench_read_path")]
    database: String,
    /// Documents to load: 1,000,000 for the real run, 10,000 for a smoke run.
    #[arg(long, default_value_t = 1_000_000)]
    docs: u64,
    /// Measured runs per workload on one connection.
    #[arg(long, default_value_t = 1000)]
    runs: usize,
    /// Unmeasured runs before them.
    #[arg(long, default_value_t = 100)]
    warmups: usize,
    /// Concurrent connections of the concurrent pass.
    #[arg(long, default_value_t = 32)]
    conc: usize,
    /// Measured runs per connection in the concurrent pass.
    #[arg(long, default_value_t = 100)]
    conc_runs: usize,
    /// Runs of the workloads without an expression index (seconds each at 1M).
    #[arg(long, default_value_t = 30)]
    slow_runs: usize,
    /// Requests per workload compared in the parity checks.
    #[arg(long, default_value_t = 8)]
    parity_samples: usize,
    /// Keep the database when done, to look at it (the next run drops it).
    #[arg(long)]
    keep: bool,
    /// Skip the runs without expression indexes.
    #[arg(long)]
    skip_unindexed: bool,
    /// Where a quiet-machine report is saved.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/spikes"))]
    out_dir: PathBuf,
}

#[expect(
    clippy::print_stdout,
    reason = "the report is the output of this benchmark binary"
)]
fn print(text: &str) {
    println!("{text}");
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let database = Database::new(&args.url, &args.database)?;
    // The idle baseline, read before anything of ours runs (the import
    // raises the load) and after a short settle.
    tokio::time::sleep(SETTLE).await;
    let before = Load::now();
    database.create().await?;
    let outcome = tokio::select! {
        outcome = bench(&args, &database) => outcome,
        signal = interrupted() => signal.and_then(|name| Err(anyhow!("interrupted ({name})"))),
    };
    // Drop after the run, whatever its outcome (a Ctrl-C included: the
    // interrupted run's future is gone, and the drop disconnects any
    // leftover connection); a failed drop must not hide a failed run.
    let dropped = if args.keep {
        Ok(())
    } else {
        database.drop().await
    };
    let output = outcome?;
    dropped?;

    let text = output.report.with_conditions(&before, &output.observed);
    print(&text);
    match save_if_quiet(&args.out_dir, &text, &before, &output.observed)? {
        Saved::To(path) => storage_spike::progress(&format!("saved {}", path.display())),
        Saved::NotSaved(why) => storage_spike::progress(&why),
    }
    if !output.gate_failures.is_empty() {
        bail!(
            "counter budgets exceeded:\n  {}",
            output.gate_failures.join("\n  ")
        );
    }
    Ok(())
}

/// Resolves with the name of the first interrupt: Ctrl-C, or SIGTERM on
/// Unix (what `kill` and a CI cancel send).
async fn interrupted() -> Result<&'static str> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
        tokio::select! {
            ctrl_c = tokio::signal::ctrl_c() => {
                ctrl_c.context("listening for Ctrl-C")?;
                Ok("Ctrl-C")
            }
            _ = term.recv() => Ok("SIGTERM"),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .context("listening for Ctrl-C")?;
        Ok("Ctrl-C")
    }
}

async fn bench(args: &Args, database: &Database) -> Result<run::Output> {
    let url = database.url()?;
    let env = Env {
        on: open_store(&url, POOL, PushdownMode::On).await?,
        off: open_store(&url, 2, PushdownMode::Off).await?,
        pool: admin_pool(&url).await?,
    };
    let settings = Settings {
        docs: args.docs,
        runs: args.runs,
        warmups: args.warmups,
        conc: args.conc,
        conc_runs: args.conc_runs,
        slow_runs: args.slow_runs,
        parity_samples: args.parity_samples,
        skip_unindexed: args.skip_unindexed,
    };
    run(&env, &settings).await.context("the benchmark failed")
}
