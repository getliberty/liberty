//! The bench sequencer and sweeper tasks.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

use super::call::{Called, Node, call, notify, publish, sweep};
use crate::measure::{Probe, RoundTrips};

/// Pending rows per sequencer call (WPD: `sequence($ds, 5000)`).
pub(super) const BATCH_LIMIT: i32 = 5_000;
/// Sweeper period.
const SWEEP_EVERY: Duration = Duration::from_millis(250);
/// Wait before an idle drain forces a WAL flush for unflushed async stamps
/// (mirrors `liberty-store`'s `IDLE_FLUSH_COALESCE`).
const IDLE_FLUSH_COALESCE: Duration = Duration::from_millis(5);
/// The sweeper stamps datasets whose oldest pending row is older than this.
pub(super) const SWEEP_AGE_MS: f64 = 200.0;
/// Pending ages above this are alerts.
const ALERT_AGE_MS: f64 = 2_000.0;
/// The channel the sequencer notifies and tailers listen on.
pub(crate) const CHANNEL: &str = "liberty";

/// Errors and alerts of the sequencers of a run (never dropped: reported).
#[derive(Debug, Default)]
pub(crate) struct SequencerHealth {
    pub(crate) errors: Mutex<BTreeMap<String, u64>>,
    pub(crate) alerts: AtomicU64,
}

impl SequencerHealth {
    pub(super) fn error(&self, error: &anyhow::Error) -> Result<()> {
        *self
            .errors
            .lock()
            .map_err(|poisoned| anyhow!("health poisoned: {poisoned}"))?
            .entry(format!("{error:#}"))
            .or_default() += 1;
        Ok(())
    }
}

/// How a node's cycles are run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sequencing {
    /// `sequence_led` with async commits + durable-read watermark (migration
    /// 0126, the product protocol).
    Leased,
    /// Synchronous `bench_sequence_led_sync` (migration 0124 comparison arm).
    LeasedSync,
    /// `sequence` on every node, each cycle waiting for the lock (before
    /// migration 0124).
    Leaderless,
    /// B11: `bench_sequence` at `synchronous_commit = off`, leaderless.
    Asynchronous,
}

/// A node's sequencer handle.
#[derive(Debug, Clone)]
pub(crate) struct Sequencer {
    /// Datasets to cycle, each with whether its next cycle is forced.
    dirty: Arc<Mutex<BTreeMap<i32, bool>>>,
    wake: Arc<Notify>,
}

/// Runtime context for running one cycle on a node.
struct CycleCtx<'a> {
    pool: &'a PgPool,
    probe: &'a Probe,
    health: &'a SequencerHealth,
    node: Node,
    me: &'a Sequencer,
}

impl Sequencer {
    /// Starts the sequencer and the sweeper of one node on `pool` (two
    /// connections: one each), as a node with a fresh lease id.
    pub(crate) fn start(
        pool: PgPool,
        probe: &Arc<Probe>,
        health: Arc<SequencerHealth>,
        sequencing: Sequencing,
        stop: watch::Receiver<bool>,
    ) -> (Self, Vec<tokio::task::JoinHandle<Result<()>>>) {
        let node = Node {
            id: Uuid::now_v7(),
            sequencing,
        };
        let me = Self {
            dirty: Arc::default(),
            wake: Arc::new(Notify::new()),
        };
        let cycle_task = spawn_cycles(
            me.clone(),
            pool.clone(),
            Arc::clone(probe),
            Arc::clone(&health),
            node,
            stop.clone(),
        );
        let sweep_task = spawn_sweeper(me.clone(), pool, Arc::clone(probe), health, stop);
        (me, vec![cycle_task, sweep_task])
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<i32, bool>>> {
        self.dirty
            .lock()
            .map_err(|poisoned| anyhow!("sequencer poisoned: {poisoned}"))
    }

    /// Schedules a cycle for `ds` (coalesced).
    pub(crate) fn poke(&self, ds: i32) -> Result<()> {
        self.ring(ds, false)
    }

    fn ring(&self, ds: i32, forced: bool) -> Result<()> {
        *self.lock()?.entry(ds).or_default() |= forced;
        self.wake.notify_one();
        Ok(())
    }

    fn is_queued(&self, ds: i32) -> Result<bool> {
        Ok(self.lock()?.contains_key(&ds))
    }
}

fn spawn_cycles(
    me: Sequencer,
    pool: PgPool,
    probe: Arc<Probe>,
    health: Arc<SequencerHealth>,
    node: Node,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let mut unflushed = HashSet::new();
        let ctx = CycleCtx {
            pool: &pool,
            probe: &probe,
            health: &health,
            node,
            me: &me,
        };
        loop {
            let flush_idle = if unflushed.is_empty() {
                tokio::select! {
                    () = me.wake.notified() => false,
                    _ = stop.changed() => return Ok(()),
                }
            } else {
                tokio::select! {
                    () = me.wake.notified() => false,
                    () = tokio::time::sleep(IDLE_FLUSH_COALESCE) => true,
                    _ = stop.changed() => return Ok(()),
                }
            };
            let datasets = std::mem::take(&mut *me.lock()?);
            if flush_idle && datasets.is_empty() {
                for ds in std::mem::take(&mut unflushed) {
                    match publish(&pool, ds, true).await {
                        Ok((newly_durable, still)) => {
                            if newly_durable {
                                notify(&pool, &probe, &health, ds).await?;
                            }
                            if still {
                                unflushed.insert(ds);
                            }
                        }
                        Err(error) => {
                            unflushed.insert(ds);
                            health.error(&error)?;
                        }
                    }
                }
                continue;
            }
            for (ds, forced) in datasets {
                let had = unflushed.remove(&ds);
                match run_cycle(&ctx, ds, forced, had).await {
                    Ok((again, still)) => {
                        if still {
                            unflushed.insert(ds);
                        }
                        if again {
                            me.ring(ds, false)?;
                        }
                    }
                    Err(error) => {
                        if had {
                            unflushed.insert(ds);
                        }
                        health.error(&error)?;
                    }
                }
            }
        }
    })
}

fn spawn_sweeper(
    me: Sequencer,
    pool: PgPool,
    probe: Arc<Probe>,
    health: Arc<SequencerHealth>,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.changed() => return Ok(()),
            }
            match sweep(&pool, &probe, &health).await {
                Ok(rows) => {
                    for (ds, age_ms) in rows {
                        if age_ms > ALERT_AGE_MS {
                            health.alerts.fetch_add(1, Ordering::Relaxed);
                        }
                        if age_ms > SWEEP_AGE_MS {
                            me.ring(ds, true)?;
                        }
                    }
                }
                Err(error) => health.error(&error.context("sweeper"))?,
            }
        }
    })
}

/// One cycle of `ds`, publishing the durable watermark (under `Leased`) and
/// waking tailers once durable; returns `(owes_another, still_unflushed)`.
async fn run_cycle(
    ctx: &CycleCtx<'_>,
    ds: i32,
    forced: bool,
    had_unflushed: bool,
) -> Result<(bool, bool)> {
    let started = Instant::now();
    let called = call(ctx.pool, ctx.node, ds, forced).await?;
    let now = Instant::now();
    let Called::Ran {
        hi,
        stamped,
        promised,
    } = called
    else {
        RoundTrips::bump(&ctx.probe.trips.deferred);
        return Ok((false, false));
    };
    RoundTrips::bump(&ctx.probe.trips.sequence);
    ctx.probe
        .stamped(ds, hi, u64::try_from(stamped)?, now - started, now)?;
    let runs_again = stamped >= i64::from(BATCH_LIMIT) || promised || ctx.me.is_queued(ds)?;
    if ctx.node.sequencing == Sequencing::Leased {
        if stamped > 0 || had_unflushed {
            let (newly_durable, unflushed) = publish(ctx.pool, ds, false).await?;
            if newly_durable || (forced && stamped > 0) {
                notify(ctx.pool, ctx.probe, ctx.health, ds).await?;
            }
            return Ok((runs_again, unflushed));
        }
        return Ok((runs_again, false));
    }
    if stamped > 0 {
        notify(ctx.pool, ctx.probe, ctx.health, ds).await?;
    }
    Ok((runs_again, false))
}
