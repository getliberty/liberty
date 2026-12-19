//! The one load step every load benchmark is built from: start a cluster,
//! snapshot the counters, sample at 10 Hz, run the open-loop load with its
//! half-time events, let the last events land, snapshot again, stop, check
//! parity, read A's lease epochs, judge validity, report.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use sqlx::Connection;

use super::side::{AtHalf, close_snapshot, open_snapshot};
use super::spec::{Step, StepResult};
use super::validity::Signals;
use crate::check;
use crate::cli::{LeaseArm, WritePath};
use crate::load::{self, LoadSpec, Workload};
use crate::measure::{Counters, IDLE_FLUSH, Probe, Sampler, Schedule};
use crate::path::{Cluster, ClusterSpec, Sequencing};
use crate::report::{RunReport, out, progress};
use crate::scenarios::env::{Ctx, Env};

/// Time after the load for the last events to reach every tailer (one
/// sweeper period, one poll, margin).
const DRAIN: Duration = Duration::from_secs(2);

fn cluster_spec(ctx: &Ctx, env: &Env, step: &Step) -> ClusterSpec {
    let args = &ctx.args;
    ClusterSpec {
        path: env.spec.path,
        nodes: args.nodes,
        writers: args.writers,
        layout: env.spec.layout,
        datasets: env.datasets.clone(),
        sequencer: step.sequencer && env.spec.path == WritePath::DStar,
        sequencing: if step.async_sequencer {
            Sequencing::Asynchronous
        } else {
            match args.sequencer_lease {
                LeaseArm::Leased => Sequencing::Leased,
                LeaseArm::LeasedSync => Sequencing::LeasedSync,
                LeaseArm::Leaderless => Sequencing::Leaderless,
            }
        },
        enqueue: step.enqueue,
        tailers: step.tailers,
    }
}

/// Runs `step` on `env`.
pub(crate) async fn run_step(ctx: &Ctx, env: &Env, step: &Step) -> Result<StepResult> {
    let args = &ctx.args;
    let duration = step.duration.unwrap_or_else(|| args.duration());
    let spec = cluster_spec(ctx, env, step);
    let probe = Arc::new(Probe::new(args.nodes)?);
    let cluster = Arc::new(Cluster::start(&env.db, &spec, Arc::clone(&probe)).await?);
    let mut stats_conn = env.db.connect("bench-counters").await?;
    let before = Counters::read(&mut stats_conn, env.db.backends()).await?;
    let sampler_conn = env.db.connect("bench-sampler").await?;
    let snapshot = if step.hold_snapshot {
        Some(open_snapshot(&env.db).await?)
    } else {
        None
    };
    let workload = Arc::new(Workload::new(
        env.datasets.clone(),
        args.docs,
        args.hot_docs,
        args.if_revision_ratio,
    ));
    progress(&format!(
        "{}: {:.0} tx/s for {} s (+{} s warm-up)",
        step.title,
        step.rate,
        duration.as_secs(),
        args.warmup_secs
    ));
    let at_half = AtHalf::schedule(
        step,
        &env.db,
        &cluster,
        env.datasets[0],
        ctx.restart.as_ref(),
        args.warmup() + duration / 2,
    )
    .await?;
    let schedule = Schedule {
        start: Instant::now(),
        warmup: args.warmup(),
        measured: duration,
    };
    probe.begin(schedule)?;
    let sampler = Sampler::start(sampler_conn, schedule.start);
    let load = load::run(
        Arc::clone(&cluster),
        workload,
        LoadSpec {
            rate: step.rate,
            schedule,
            max_in_flight: args.max_in_flight,
        },
    )
    .await?;
    at_half.join().await?;
    if step.tailers {
        tokio::time::sleep(DRAIN).await;
    }
    if let Some(conn) = snapshot {
        close_snapshot(conn).await?;
    }
    let samples = sampler.stop().await?;
    tokio::time::sleep(IDLE_FLUSH).await;
    let counters = Counters::read(&mut stats_conn, env.db.backends())
        .await?
        .since(&before);
    stats_conn.close().await?;
    let report = probe.report()?;
    let Ok(cluster) = Arc::try_unwrap(cluster) else {
        bail!("cluster still shared after the load")
    };
    let (tail, seq) = (
        Arc::clone(&cluster.tail_health),
        Arc::clone(&cluster.sequencer_health),
    );
    cluster.shutdown().await?;
    let parity = if step.check {
        let pool = env.db.pool(2, "bench-check").await?;
        let parity = check::check(&pool, &env.datasets, &report.answers).await?;
        pool.close().await;
        Some(parity)
    } else {
        None
    };
    let epochs = lease_epochs(env).await?;
    let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
    let t = &probe.trips;
    let run = RunReport {
        title: step.title.clone(),
        offered: step.rate,
        schedule,
        load,
        probe: &report,
        counters,
        samples: &samples,
        parity,
        tail: &tail,
        sequencer: &seq,
        trips: [
            ("read", get(&t.read)),
            ("commit", get(&t.commit)),
            ("C2 lookup", get(&t.lookup)),
            ("sequence", get(&t.sequence)),
            ("deferred", get(&t.deferred)),
            ("notify", get(&t.notify)),
            ("tail", get(&t.tail)),
            ("orphaned replies", get(&t.orphaned)),
        ],
    };
    run.print()?;
    if step.hold_snapshot {
        out(&format!(
            "txn_pending dead tuples max {}",
            samples.pending_dead_max()
        ));
    }
    if !epochs.is_empty() {
        out(&format!(
            "A lease at the end (dataset, epoch; 1 = never taken over): {epochs:?}"
        ));
    }
    if let Some(dir) = &ctx.raw_dir {
        run.write_raw(dir, &raw_stem(&step.title))?;
    }
    let sequencer_errors = seq
        .errors
        .lock()
        .map_err(|p| anyhow!("health poisoned: {p}"))?
        .clone();
    let invalid = Signals {
        step,
        parity: parity.as_ref(),
        tail_gaps: get(&tail.gaps),
        sequencer_errors: &sequencer_errors,
        pending_alerts: get(&seq.alerts),
        request_errors: &report.errors,
        unobserved: report.unobserved,
        epochs: &epochs,
    }
    .invalid();
    for why in &invalid {
        out(&format!("**invalid run: {why}**"));
    }
    let parity_failure = parity.filter(|p| !p.passed()).map(|p| p.line());
    Ok(StepResult {
        headline: run.headline(),
        invalid,
        epochs,
        parity_failure,
    })
}

/// A's lease epochs at the end of a run (empty under D*).
async fn lease_epochs(env: &Env) -> Result<Vec<(i32, i64)>> {
    if env.spec.path != WritePath::SingleWriter {
        return Ok(Vec::new());
    }
    let mut conn = env.db.connect("bench-lease-epochs").await?;
    let epochs = sqlx::query_as("SELECT dataset_id, epoch FROM dataset_writer ORDER BY 1")
        .fetch_all(&mut conn)
        .await?;
    conn.close().await?;
    Ok(epochs)
}

/// A file name stem for `title`.
fn raw_stem(title: &str) -> String {
    title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}
