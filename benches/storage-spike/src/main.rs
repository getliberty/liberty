//! Storage spike: measures GROQ-shaped queries on PostgreSQL 18 at 1M documents.
//!
//! `cargo run --release -p storage-spike -- --docs 1000000` loads the dataset (unless already
//! loaded with `--reuse`), runs every measurement and prints a markdown report on stdout.
#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "throwaway benchmark: counts and latencies are far below the lossy ranges"
)]

mod batch;
mod listen;
mod mutations;
mod queries;
mod setup;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::watch;

use crate::mutations::{Mode, WriteResult};
use crate::setup::exec;
use crate::stats::Summary;
use storage_spike::generate::Layout;
use storage_spike::{generate, progress, stats};

#[derive(Parser)]
struct Args {
    /// The spike database, e.g. `$DATABASE_URL` of `cargo xtask env` with the
    /// database name `spike`.
    #[arg(long, env = "SPIKE_DATABASE_URL")]
    url: String,
    #[arg(long, default_value_t = 1_000_000)]
    docs: u64,
    /// Keep already-loaded data when the document count matches.
    #[arg(long)]
    reuse: bool,
    /// Measured runs per query on a single connection.
    #[arg(long, default_value_t = 1000)]
    runs: usize,
    /// Concurrent connections for the concurrent pass.
    #[arg(long, default_value_t = 32)]
    conc: usize,
    /// Measured runs per connection in the concurrent pass.
    #[arg(long, default_value_t = 100)]
    conc_runs: usize,
    /// Cap on runs for queries that scan (Q5 without index, `Q2bAll`).
    #[arg(long, default_value_t = 100)]
    slow_runs: usize,
    /// Sections to run: queries, writes, knee.
    #[arg(long, value_delimiter = ',', default_value = "queries,writes,knee")]
    only: Vec<String>,
    #[arg(long, default_value_t = 60)]
    m1_secs: u64,
    #[arg(long, default_value_t = 15)]
    knee_secs: u64,
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "250,500,750,1000,1500,2000,3000,4000,6000,8000,12000,16000"
    )]
    knee_rates: Vec<u32>,
    /// Commit modes to run: single (with notify), nonotify, batched.
    #[arg(long, value_delimiter = ',', default_value = "single,nonotify,batched")]
    modes: Vec<String>,
    /// Only these queries (enum names, e.g. `Q3,Q1b`), in the current index state.
    #[arg(long, value_delimiter = ',')]
    queries: Vec<String>,
    /// Vary type (all 10) and offset (0..5000) per run for Q1/Q1b/Q5/Q6 instead of
    /// the fixed head-of-list `article` page.
    #[arg(long)]
    vary: bool,
}

#[expect(
    clippy::print_stdout,
    reason = "the report is the output of this benchmark binary"
)]
pub(crate) fn out(line: &str) {
    println!("{line}");
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let pool = PgPoolOptions::new()
        .max_connections(56)
        .connect(&args.url)
        .await?;
    let layout = Arc::new(Layout::new(args.docs));

    out("# Storage spike results\n");
    out("## Postgres settings\n");
    for s in setup::settings(&pool).await? {
        out(&format!("- {s}"));
    }
    let have = setup::existing_docs(&pool).await?;
    if !args.reuse || u64::try_from(have)? != layout.total() {
        progress(&format!("loading {} documents", layout.total()));
        out("\n## Load\n");
        for f in setup::load(&pool, &layout).await? {
            out(&format!("- {f}"));
        }
    }
    out("\n## Dataset\n");
    for f in setup::describe(&pool).await? {
        out(&format!("- {f}"));
    }
    if args.only.iter().any(|s| s == "queries") {
        queries::run_queries(&pool, &layout, &args).await?;
    }
    let all_modes = [
        (
            "single",
            "per-transaction commit, with pg_notify",
            Mode::Single { notify: true },
        ),
        (
            "nonotify",
            "per-transaction commit, without pg_notify",
            Mode::Single { notify: false },
        ),
        (
            "batched",
            "group commit (one writer per dataset), with pg_notify",
            Mode::Batched(batch::Writer::spawn(&pool)),
        ),
    ];
    let modes: Vec<(&str, Mode)> = all_modes
        .into_iter()
        .filter(|m| args.modes.iter().any(|s| s == m.0))
        .map(|m| (m.1, m.2))
        .collect();
    if args.only.iter().any(|s| s == "writes") {
        for (label, mode) in modes
            .iter()
            .filter(|m| !matches!(m.1, Mode::Single { notify: false }))
        {
            run_m1_l1(&pool, &layout, &args, label, mode).await?;
        }
    }
    if args.only.iter().any(|s| s == "knee") {
        for (label, mode) in &modes {
            run_knee(&pool, &layout, &args, label, mode).await?;
        }
    }
    Ok(())
}

fn write_row(name: &str, w: &WriteResult) -> String {
    let note = format!(
        "target {} tx/s, achieved {:.0}, errors {}, rev conflicts {}{}",
        w.target,
        w.achieved,
        w.errors,
        w.conflicts,
        w.first_error
            .as_deref()
            .map_or_else(String::new, |e| format!(", first error: {e}"))
    );
    Summary::from_hist(name, "open loop", &w.latency, w.wall, note).row()
}

async fn run_m1_l1(
    pool: &PgPool,
    layout: &Arc<Layout>,
    a: &Args,
    label: &str,
    mode: &Mode,
) -> Result<()> {
    progress(&format!("M1 + L1 ({label}): 500 tx/s for {} s", a.m1_secs));
    exec(pool, "VACUUM dataset_seq, documents").await?;
    exec(pool, "CHECKPOINT").await?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let tailer = listen::spawn_tailer(pool, stop_rx).await?;
    let w = mutations::run(pool, layout, 500, a.m1_secs, mode).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    stop_tx.send(true)?;
    let delivered = tailer.await??;
    let l = listen::join(&w.commits, &delivered)?;
    out(&format!(
        "\n## Writes and listen (M1 + L1, concurrently), {label}\n"
    ));
    out(Summary::header());
    out(&write_row("M1 patch tx, scheduled start → commit ack", &w));
    let stmt = Summary::from_hist(
        "M1 commit statement only (send → ack)",
        "open loop",
        &w.commit_stmt,
        w.wall,
        String::new(),
    );
    out(&stmt.row());
    let note = format!("{} commits not delivered", l.missing);
    out(&Summary::from_hist(
        "L1 commit ack → tailer has row",
        "500 tx/s",
        &l.after_ack,
        w.wall,
        note.clone(),
    )
    .row());
    out(&Summary::from_hist(
        "L1 commit sent → tailer has row",
        "500 tx/s",
        &l.after_send,
        w.wall,
        note,
    )
    .row());
    if !l.server.is_empty() {
        let s = Summary::from_hist(
            "L1 server commit ts → tailer read",
            "500 tx/s",
            &l.server,
            w.wall,
            String::new(),
        );
        out(&s.row());
    }
    Ok(())
}

async fn run_knee(
    pool: &PgPool,
    layout: &Arc<Layout>,
    a: &Args,
    label: &str,
    mode: &Mode,
) -> Result<()> {
    exec(pool, "VACUUM dataset_seq, documents").await?;
    exec(pool, "CHECKPOINT").await?;
    out(&format!(
        "\n## Write throughput knee, one dataset, {label} ({} s per step)\n",
        a.knee_secs
    ));
    out(Summary::header());
    for &rate in &a.knee_rates {
        progress(&format!("knee {label}: {rate} tx/s"));
        exec(pool, "VACUUM dataset_seq").await?;
        let w = mutations::run(pool, layout, rate, a.knee_secs, mode).await?;
        let p99 = w.latency.value_at_quantile(0.99) as f64 / 1000.0;
        out(&write_row(&format!("M1 @ {rate} tx/s"), &w));
        if p99 > 10.0 || w.errors > 0 || w.achieved < 0.95 * f64::from(rate) {
            out(&format!(
                "\nKnee reached at {rate} tx/s (p99 {p99:.2} ms, errors {}, achieved {:.0}).",
                w.errors, w.achieved
            ));
            break;
        }
    }
    Ok(())
}
