//! The open-loop load generator: request `i` is scheduled at
//! `start + i / rate` whatever happened to earlier requests, and every
//! latency is measured from that scheduled instant (no coordinated
//! omission: a stalled server shows up as latency, not as fewer requests).
//! A request arriving with `max_in_flight` requests outstanding is shed
//! (G7's admission control) and counted. Requests round-robin over nodes
//! and datasets.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::measure::Schedule;
use crate::path::plan::{DocPatch, WriteRequest};
use crate::path::{Cluster, CommitOutcome};
use crate::setup::docgen::doc_id;

/// What requests to make.
#[derive(Debug)]
pub(crate) struct Workload {
    datasets: Vec<i32>,
    docs: u64,
    hot: Option<u64>,
    if_revision_ratio: f64,
    /// The last revision this client saw acknowledged, per document.
    last_rev: Mutex<HashMap<(i32, String), String>>,
    rng: Mutex<SmallRng>,
}

impl Workload {
    /// Single-document `set` patches over `docs` seeded documents (or the
    /// first `hot` of them), `if_revision_ratio` of them guarded by the
    /// last acknowledged revision.
    pub(crate) fn new(
        datasets: Vec<i32>,
        docs: u64,
        hot: Option<u64>,
        if_revision_ratio: f64,
    ) -> Self {
        Self {
            datasets,
            docs,
            hot,
            if_revision_ratio,
            last_rev: Mutex::new(HashMap::new()),
            rng: Mutex::new(SmallRng::seed_from_u64(0x5eed)),
        }
    }

    /// Request number `n`.
    pub(crate) fn request(&self, n: u64) -> Result<WriteRequest> {
        let ds_index = usize::try_from(n)? % self.datasets.len();
        let ds = self.datasets[ds_index];
        let (doc, guarded) = {
            let mut rng = self.rng.lock().map_err(|p| anyhow!("rng poisoned: {p}"))?;
            let span = self.hot.unwrap_or(self.docs).min(self.docs).max(1);
            (
                rng.random_range(0..span),
                rng.random_bool(self.if_revision_ratio.clamp(0.0, 1.0)),
            )
        };
        let id = doc_id(doc);
        let if_revision = if guarded {
            self.last_rev
                .lock()
                .map_err(|p| anyhow!("revisions poisoned: {p}"))?
                .get(&(ds, id.clone()))
                .cloned()
        } else {
            None
        };
        let patch = DocPatch::set(
            &id,
            &json!({"title": format!("edit {n}"), "rating": n % 6}),
            if_revision,
        )?;
        Ok(WriteRequest {
            ds,
            txn: uuid::Uuid::now_v7().to_string(),
            docs: vec![patch],
            family_lock: false,
        })
    }

    /// Remembers a committed revision for later `ifRevisionID`s.
    pub(crate) fn acked(&self, req: &WriteRequest, outcome: &CommitOutcome) -> Result<()> {
        if matches!(outcome, CommitOutcome::Committed { .. }) {
            let mut revs = self
                .last_rev
                .lock()
                .map_err(|p| anyhow!("revisions poisoned: {p}"))?;
            for doc in &req.docs {
                revs.insert((req.ds, doc.id.clone()), req.txn.clone());
            }
        }
        Ok(())
    }
}

/// How hard and how long.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoadSpec {
    pub(crate) rate: f64,
    pub(crate) schedule: Schedule,
    pub(crate) max_in_flight: usize,
}

/// What the generator did.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct LoadStats {
    pub(crate) scheduled: u64,
    pub(crate) shed: u64,
    /// Worst lateness of the generator itself (a busy client machine).
    pub(crate) max_lag: Duration,
    /// From the end of the schedule until the last admitted request was
    /// answered: how long the backlog took to clear (G7's recovery).
    pub(crate) drain: Duration,
}

/// Runs the load against `cluster`; waits for every admitted request.
pub(crate) async fn run(
    cluster: Arc<Cluster>,
    workload: Arc<Workload>,
    spec: LoadSpec,
) -> Result<LoadStats> {
    let interval = Duration::from_secs_f64(1.0 / spec.rate.max(0.001));
    let start = Instant::from_std(spec.schedule.start);
    let mut stats = LoadStats::default();
    let mut tasks: JoinSet<Result<()>> = JoinSet::new();
    let sent = Arc::new(AtomicU64::new(0));
    for i in 0_u64.. {
        let offset = interval.mul_f64(i as f64);
        if offset >= spec.schedule.total() {
            break;
        }
        let scheduled = start + offset;
        tokio::time::sleep_until(scheduled).await;
        stats.max_lag = stats
            .max_lag
            .max(Instant::now().saturating_duration_since(scheduled));
        stats.scheduled += 1;
        while let Some(done) = tasks.try_join_next() {
            done.context("request task panicked")??;
        }
        let req = workload.request(i)?;
        let node = usize::try_from(i)? % cluster.len();
        cluster
            .probe
            .start(&req.txn, req.ds, node, scheduled.into_std())?;
        if tasks.len() >= spec.max_in_flight {
            stats.shed += 1;
            cluster
                .probe
                .acked(&req.txn, &CommitOutcome::Shed, std::time::Instant::now())?;
            continue;
        }
        let (cluster, workload, sent) = (
            Arc::clone(&cluster),
            Arc::clone(&workload),
            Arc::clone(&sent),
        );
        tasks.spawn(async move {
            sent.fetch_add(1, Ordering::Relaxed);
            match cluster.write(node, &req).await {
                Ok(outcome) => {
                    cluster
                        .probe
                        .acked(&req.txn, &outcome, std::time::Instant::now())?;
                    workload.acked(&req, &outcome)
                }
                Err(error) => cluster.probe.failed(&req.txn, &error),
            }
        });
    }
    let schedule_end = start + spec.schedule.total();
    while let Some(done) = tasks.join_next().await {
        done.context("request task panicked")??;
    }
    stats.drain = Instant::now().saturating_duration_since(schedule_end);
    Ok(stats)
}
