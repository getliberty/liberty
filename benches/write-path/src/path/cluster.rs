//! The in-process cluster: `nodes` API nodes, each with its own pools (no
//! connection is shared between nodes), running one write path. Under D*
//! every node has a writer pool, a sequencer + sweeper and a tailer; under
//! A every node runs a lease keeper (a writer per owned dataset) and a
//! tailer, and forwards requests to the owner through the router.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use super::dstar::DStarWriter;
use super::lease::{Router, keep_leases, lease_connections};
use super::outcome::CommitOutcome;
use super::plan::WriteRequest;
use super::sequencer::{Sequencer, SequencerHealth, Sequencing};
use super::single_writer::{Job, WriterSpec};
use super::tailer::{self, TailHealth};
use crate::cli::WritePath;
use crate::layout::Layout;
use crate::measure::{NodeId, Probe};
use crate::setup::BenchDb;

/// How long an A request waits for an owner (lease TTL + takeover margin)
/// before it is shed.
const ROUTE_DEADLINE: Duration = Duration::from_secs(12);
/// Router poll while no owner is registered.
const ROUTE_RETRY: Duration = Duration::from_millis(20);

/// What to start.
#[derive(Debug, Clone)]
pub(crate) struct ClusterSpec {
    pub(crate) path: WritePath,
    pub(crate) nodes: usize,
    pub(crate) writers: u32,
    pub(crate) layout: Layout,
    pub(crate) datasets: Vec<i32>,
    /// D*: run sequencers (off for B1).
    pub(crate) sequencer: bool,
    /// D*: how the sequencers run (the lease, without it, or B11).
    pub(crate) sequencing: Sequencing,
    /// D*: enqueue into `txn_pending` (off only for B7's ablation).
    pub(crate) enqueue: bool,
    /// Run tailers.
    pub(crate) tailers: bool,
}

enum Writer {
    DStar(DStarWriter, Option<Sequencer>),
    Single(Router),
}

struct Node {
    writer: Writer,
    stop: watch::Sender<bool>,
}

/// A running cluster.
pub(crate) struct Cluster {
    nodes: Vec<Node>,
    tasks: Vec<JoinHandle<Result<()>>>,
    pub(crate) probe: Arc<Probe>,
    pub(crate) sequencer_health: Arc<SequencerHealth>,
    pub(crate) tail_health: Arc<TailHealth>,
}

impl Cluster {
    /// Starts every node.
    pub(crate) async fn start(db: &BenchDb, spec: &ClusterSpec, probe: Arc<Probe>) -> Result<Self> {
        let sequencer_health = Arc::new(SequencerHealth::default());
        let tail_health = Arc::new(TailHealth::default());
        let router = Router::default();
        let mut nodes = Vec::with_capacity(spec.nodes);
        let mut tasks = Vec::new();
        for id in 0..spec.nodes {
            let (stop, stop_rx) = watch::channel(false);
            let writer = match spec.path {
                WritePath::DStar => {
                    let pool = db.pool(spec.writers, &format!("node-{id}-writer")).await?;
                    sqlx::query("SELECT liberty_write.set_enqueue($1)")
                        .bind(spec.enqueue)
                        .execute(&pool)
                        .await
                        .context("set_enqueue")?;
                    let writer = DStarWriter {
                        pool,
                        layout: spec.layout,
                        probe: Arc::clone(&probe),
                        skew: time::Duration::ZERO,
                    };
                    let sequencer = if spec.sequencer {
                        let pool = db.pool(2, &format!("node-{id}-sequencer")).await?;
                        let (sequencer, handles) = Sequencer::start(
                            pool,
                            &probe,
                            Arc::clone(&sequencer_health),
                            spec.sequencing,
                            stop_rx.clone(),
                        );
                        tasks.extend(handles);
                        Some(sequencer)
                    } else {
                        None
                    };
                    Writer::DStar(writer, sequencer)
                }
                WritePath::SingleWriter => {
                    let writer_pool = db.pool(3, &format!("node-{id}-writer")).await?;
                    let lease_pool = db
                        .pool(
                            lease_connections(spec.datasets.len())?,
                            &format!("node-{id}-lease"),
                        )
                        .await?;
                    let spec_w = WriterSpec {
                        pool: writer_pool,
                        layout: spec.layout,
                        probe: Arc::clone(&probe),
                    };
                    tasks.push(keep_leases(
                        lease_pool,
                        id,
                        spec.datasets.clone(),
                        router.clone(),
                        spec_w,
                        stop_rx.clone(),
                    ));
                    Writer::Single(router.clone())
                }
            };
            if spec.tailers {
                let pool = db.pool(2, &format!("node-{id}-tailer")).await?;
                tasks.push(
                    tailer::start(
                        pool,
                        id,
                        spec.datasets.clone(),
                        Arc::clone(&probe),
                        Arc::clone(&tail_health),
                        stop_rx,
                    )
                    .await?,
                );
            }
            nodes.push(Node { writer, stop });
        }
        if spec.path == WritePath::SingleWriter {
            wait_for_owners(&router, &spec.datasets).await?;
        }
        Ok(Self {
            nodes,
            tasks,
            probe,
            sequencer_health,
            tail_health,
        })
    }

    /// Node count.
    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Sends `req` through node `node`, as a client of that node would.
    pub(crate) async fn write(&self, node: NodeId, req: &WriteRequest) -> Result<CommitOutcome> {
        let target = self
            .nodes
            .get(node)
            .ok_or_else(|| anyhow!("no node {node}"))?;
        match &target.writer {
            Writer::DStar(writer, sequencer) => {
                let outcome = writer.write(req).await?;
                if let (CommitOutcome::Committed { .. }, Some(sequencer)) = (&outcome, sequencer) {
                    sequencer.poke(req.ds)?;
                }
                Ok(outcome)
            }
            Writer::Single(router) => route(router, req).await,
        }
    }

    /// Node `node`'s D* writer (faults), if the cluster runs D*.
    pub(crate) fn dstar(&self, node: NodeId) -> Option<&DStarWriter> {
        match &self.nodes.get(node)?.writer {
            Writer::DStar(writer, _) => Some(writer),
            Writer::Single(_) => None,
        }
    }

    /// The node a kill fault targets: A, the owner of `ds`; D*, node 1
    /// (node 0 when alone).
    pub(crate) fn victim(&self, ds: i32) -> Result<NodeId> {
        match self.nodes.first().map(|n| &n.writer) {
            Some(Writer::Single(router)) => Ok(router
                .owner(ds)?
                .ok_or_else(|| anyhow!("dataset {ds} has no owner"))?
                .node),
            _ => Ok(usize::from(self.nodes.len() > 1)),
        }
    }

    /// Kills node `node`: its writers, sequencer, leases and tailer stop.
    pub(crate) fn kill(&self, node: NodeId) -> Result<()> {
        self.nodes
            .get(node)
            .ok_or_else(|| anyhow!("no node {node}"))?
            .stop
            .send_replace(true);
        Ok(())
    }

    /// Stops every node and returns the first task error, if any.
    pub(crate) async fn shutdown(self) -> Result<()> {
        for node in &self.nodes {
            node.stop.send_replace(true);
        }
        let mut first = None;
        for task in self.tasks {
            if let Err(error) = task.await.map_err(anyhow::Error::from).and_then(|r| r)
                && first.is_none()
            {
                first = Some(error);
            }
        }
        first.map_or(Ok(()), Err)
    }
}

async fn wait_for_owners(router: &Router, datasets: &[i32]) -> Result<()> {
    let deadline = tokio::time::Instant::now() + ROUTE_DEADLINE;
    for &ds in datasets {
        while router.owner(ds)?.is_none() {
            if tokio::time::Instant::now() > deadline {
                return Err(anyhow!("no node acquired the lease of dataset {ds}"));
            }
            tokio::time::sleep(ROUTE_RETRY).await;
        }
    }
    Ok(())
}

/// A's forward: to the owner's queue; on a dead or fenced owner, again
/// (the same transaction id, so a committed retry answers "exists").
async fn route(router: &Router, req: &WriteRequest) -> Result<CommitOutcome> {
    let deadline = tokio::time::Instant::now() + ROUTE_DEADLINE;
    while tokio::time::Instant::now() < deadline {
        let Some(owner) = router.owner(req.ds)? else {
            tokio::time::sleep(ROUTE_RETRY).await;
            continue;
        };
        let (reply, answer) = oneshot::channel();
        if owner
            .jobs
            .send(Job {
                req: req.clone(),
                reply,
            })
            .await
            .is_err()
        {
            tokio::time::sleep(ROUTE_RETRY).await;
            continue;
        }
        match answer.await {
            Ok(Ok(CommitOutcome::Shed)) => tokio::time::sleep(ROUTE_RETRY).await,
            Ok(result) => return result,
            Err(_owner_gone) => tokio::time::sleep(ROUTE_RETRY).await,
        }
    }
    Ok(CommitOutcome::Shed)
}
