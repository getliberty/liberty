//! Command line: one subcommand per WPD §9 benchmark, the gate presets of
//! WPD §8/§12, the read workloads and the §13 claims. Defaults are the
//! certifying protocol (WPD §12: 1M documents, 2 min warm-up, 10 min
//! measured); `--smoke` shrinks everything to a 10 s check of the harness.

use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};

use crate::layout::Layout;

/// Decision harness for the write path (D* vs A) and the storage layout.
#[derive(Debug, Parser)]
#[command(name = "write-path")]
pub(crate) struct Cli {
    /// Which Postgres server: the dedicated native cluster (G1b's
    /// certifying server), the dedicated bench container
    /// (`benches/write-path/compose.yaml`), or the shared dev one
    /// (`DATABASE_URL`, smoke runs only). Both dedicated servers are
    /// defined in `benches/write-path/bench.toml`.
    #[arg(long, value_enum, default_value = "bench")]
    pub(crate) server: ServerChoice,
    /// The dev server URL (`cargo xtask env` prints it; `.cargo/config.toml`
    /// sets it for `cargo run`). Only read with `--server dev`.
    #[arg(long, env = "DATABASE_URL")]
    pub(crate) database_url: Option<String>,
    #[command(flatten)]
    pub(crate) run: RunArgs,
    #[command(subcommand)]
    pub(crate) bench: Bench,
}

/// Knobs shared by every subcommand.
#[derive(Debug, Clone, clap::Args)]
pub(crate) struct RunArgs {
    /// The `documents` layout.
    #[arg(long, value_enum, default_value = "l-text-shadow")]
    pub(crate) layout: Layout,
    /// Seed documents per dataset (WPD §12.5: the spike's 1M).
    #[arg(long, default_value_t = 1_000_000)]
    pub(crate) docs: u64,
    /// Measured seconds per load step (WPD §12.7: 10 min; G9 35 min).
    #[arg(long, default_value_t = 600)]
    pub(crate) duration_secs: u64,
    /// Warm-up seconds before measuring (WPD §12.7: 2 min).
    #[arg(long, default_value_t = 120)]
    pub(crate) warmup_secs: u64,
    /// API nodes (in-process, each with its own pools; WPD §12.6: 3).
    #[arg(long, default_value_t = 3)]
    pub(crate) nodes: usize,
    /// Writer connections per node.
    #[arg(long, default_value_t = 8)]
    pub(crate) writers: u32,
    /// Datasets (G3: 8).
    #[arg(long, default_value_t = 1)]
    pub(crate) datasets: usize,
    /// Offered load, transactions per second over all datasets.
    #[arg(long, default_value_t = 200.0)]
    pub(crate) rate: f64,
    /// Admission bound: a request arriving with this many in flight is shed
    /// (counted as a 503, G7).
    #[arg(long, default_value_t = 2_000)]
    pub(crate) max_in_flight: usize,
    /// Write to this many hot documents instead of all (G6: 1).
    #[arg(long)]
    pub(crate) hot_docs: Option<u64>,
    /// Share of transactions carrying `ifRevisionID` (G6: 0.5).
    #[arg(long, default_value_t = 0.0)]
    pub(crate) if_revision_ratio: f64,
    /// Keep the bench database after the run (for a later `check`).
    #[arg(long)]
    pub(crate) keep_db: bool,
    /// Smoke mode: 2,000 documents, 10 s, 2 nodes, 3 writers, 50 tx/s.
    /// Numbers are printed and must be discarded.
    #[arg(long)]
    pub(crate) smoke: bool,
    /// Shell command that restarts the Postgres server (B5/B11 restart
    /// fault). A dedicated bench server needs none (it restarts itself);
    /// never the shared dev container: there, without it, the restart
    /// fault is reported as not run.
    #[arg(long)]
    pub(crate) restart_cmd: Option<String>,
    /// Repetitions of every load step (WPD §12.7: 3; the report gives the
    /// median and the worst run).
    #[arg(long, default_value_t = 1)]
    pub(crate) repeat: usize,
    /// Refuse to start (and discard runs) unless the machine is quiet
    /// (`benches/write-path/bench.toml` [quiet] thresholds). G1b sets it.
    #[arg(long)]
    pub(crate) certify: bool,
    /// D*: whether busy datasets elect a sequencing leader (migration
    /// 0124) or every node's cycle waits for the dataset's lock (B2/B10's
    /// comparison arm, the protocol before it).
    #[arg(long, value_enum, default_value = "leased")]
    pub(crate) sequencer_lease: LeaseArm,
    /// Write raw samples (CSV) here.
    #[arg(long)]
    pub(crate) raw_dir: Option<std::path::PathBuf>,
}

impl RunArgs {
    /// The arguments with `--smoke` applied.
    pub(crate) fn resolved(&self) -> Self {
        let mut out = self.clone();
        if self.smoke {
            out.docs = out.docs.min(2_000);
            out.duration_secs = out.duration_secs.min(10);
            out.warmup_secs = 0;
            out.nodes = out.nodes.min(2);
            out.writers = out.writers.min(3);
            out.rate = out.rate.min(50.0);
        }
        out
    }

    /// The measured window.
    pub(crate) fn duration(&self) -> Duration {
        Duration::from_secs(self.duration_secs)
    }

    /// The warm-up window.
    pub(crate) fn warmup(&self) -> Duration {
        Duration::from_secs(self.warmup_secs)
    }
}

/// B1's offered rates when none are given (WPD §9: 100 to 4,000 tx/s).
pub(crate) const B1_RATES: [f64; 6] = [100.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0];

/// One benchmark.
#[derive(Debug, Clone, Subcommand)]
pub(crate) enum Bench {
    /// B1: D* `commit_txn`, no sequencer; the knee over `--rates`, per
    /// layout (the `--layout` one's knee is D*'s capacity).
    B1 {
        /// Offered rates (tx/s); none given: `B1_RATES`.
        #[arg(long, value_delimiter = ',')]
        rates: Vec<f64>,
    },
    /// B2: D* + sequencer + tailers on every node: G5, G4, commit→stamp.
    B2,
    /// B5: fault injection (D*), then the parity check (G8).
    B5,
    /// B6: notify-only transactions: WAL flushes and shared-object lock waits.
    B6,
    /// B7: WAL per commit by layout, index set, `wal_compression`, queue
    /// overhead and the `doc_ids` index.
    B7,
    /// B8: fallback A (lease + epoch, in-writer apply, depth 2, bisect)
    /// over `--rates`: its capacity (G7's `CAP_A`).
    B8 {
        /// Offered rates (tx/s); none given: `B1_RATES`.
        #[arg(long, value_delimiter = ',')]
        rates: Vec<f64>,
    },
    /// B10: G9, G2's load with a REPEATABLE READ snapshot held open for
    /// 35 min, against the same load without one.
    B10 {
        /// Hold the snapshot this many seconds instead of G9's 35 min (an
        /// exploratory, reduced arm; refused with `--certify`).
        #[arg(long)]
        snapshot_secs: Option<u64>,
    },
    /// B11: B2 with the sequencer at `synchronous_commit = off`, then under
    /// a server restart halfway.
    B11,
    /// B12: A's lease failover: owner killed under load; stale owner fenced.
    B12,
    /// B13: history reads by revision right after the ack.
    B13,
    /// Read workloads RW1-RW3 and RW6 on every layout.
    Reads,
    /// The WPD §13 claims, each as a check.
    Claims,
    /// A gate preset (WPD §8) on one write path.
    Gate {
        /// Which gate.
        #[arg(value_enum)]
        gate: Gate,
        /// Which write path.
        #[arg(long, value_enum, default_value = "d-star")]
        path: WritePath,
        /// G7: the measured capacity (tx/s) to double.
        #[arg(long)]
        capacity: Option<f64>,
    },
    /// The certifying protocol (WPD §12 order), every other benchmark, and
    /// the decision rules (with `--smoke`: the harness smoke run).
    All,
    /// The dedicated bench server `--server` names (container or native).
    Server {
        #[arg(value_enum)]
        action: ServerAction,
    },
    /// Preflight: machine quietness, hardware, `SHOW ALL`, `pg_test_fsync`
    /// (host and container), printed; with `--certify`, fails when not quiet.
    Preflight,
}

/// How D*'s sequencers share a busy dataset (`--sequencer-lease`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum LeaseArm {
    /// `sequence_led`: one node leads with async commits + durable-read
    /// watermark (migration 0126, the product protocol).
    Leased,
    /// Synchronous `sequence_led` (migration 0124, comparison arm before B11).
    LeasedSync,
    /// `sequence` on every node, each cycle queueing on the lock (before 0124).
    Leaderless,
}

/// Which server the bench database is created on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ServerChoice {
    /// The dedicated container of `benches/write-path/compose.yaml`.
    Bench,
    /// The dedicated native cluster (`bench.toml` `[native]`): `initdb`
    /// into its own data directory, started and stopped by the harness.
    Native,
    /// The shared dev Postgres (`DATABASE_URL`); never for certifying runs.
    Dev,
}

/// What to do with the dedicated bench server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ServerAction {
    /// Create it fresh (container: new volume; native: `initdb`) and
    /// wait until it accepts connections.
    Up,
    /// Stop it and remove its data (only the bench server's own).
    Down,
    /// Print its URL.
    Url,
}

/// The write path under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(crate) enum WritePath {
    /// D*: commit, then sequence.
    DStar,
    /// A: one writer per dataset, lease + fencing epoch.
    SingleWriter,
}

/// How `txn_index.doc_ids` is indexed (B7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum DocIdsIndex {
    /// GIN over the array (the migration's).
    Gin,
    /// A `(dataset_id, doc_id, txn_id)` side table.
    Side,
    /// No index.
    None,
}

impl DocIdsIndex {
    /// The name `set_doc_ids_index` knows it by.
    pub(crate) fn sql_name(self) -> &'static str {
        match self {
            Self::Gin => "gin",
            Self::Side => "side",
            Self::None => "none",
        }
    }
}

/// The gates of WPD §8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(crate) enum Gate {
    /// 200 tx/s, one dataset: G5 p50 ≤ 8 ms, p99 ≤ 30 ms.
    G5,
    /// 500 tx/s: G5 p99 ≤ 50 ms, no drift.
    G5c,
    /// 500 tx/s for the duration: ≥ 99% achieved, ack p99 ≤ 20 ms.
    G2,
    /// 8 datasets × 250 tx/s: G5 p99 ≤ 50 ms.
    G3,
    /// One hot document, 50 tx/s, half with `ifRevisionID`.
    G6,
    /// Twice the capacity: admitted p99 bounded, recovery ≤ 10 s.
    G7,
}
