//! Fallback A's ownership: a lease row per dataset with a fencing epoch
//! (WPD §3.A). Each node keeps trying to acquire every dataset whose lease
//! expired and renews the ones it holds every second, all datasets at once
//! (one slow renewal never delays another dataset's); the router stands in
//! for the internal HTTP forward (in-process: no network hop is measured).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use futures_util::future::join_all;
use sqlx::PgPool;
use tokio::sync::{mpsc, watch};

use super::single_writer::{Job, WriterSpec, spawn_writer};
use crate::measure::NodeId;

/// Renewal period (WPD: every 1 s; the 5 s TTL is `acquire_lease`'s default).
const RENEW_EVERY: Duration = Duration::from_secs(1);

/// Connections a node's lease keeper needs for `datasets` datasets.
pub(crate) fn lease_connections(datasets: usize) -> Result<u32> {
    Ok(u32::try_from(datasets.clamp(1, 16))?)
}

/// The current owner of a dataset, as the router knows it.
#[derive(Debug, Clone)]
pub(crate) struct Owner {
    pub(crate) node: NodeId,
    pub(crate) jobs: mpsc::Sender<Job>,
}

/// Dataset → owner, shared by every node of the in-process cluster.
#[derive(Debug, Default, Clone)]
pub(crate) struct Router(Arc<RwLock<HashMap<i32, Owner>>>);

impl Router {
    /// The owner of `ds`, if one is registered.
    pub(crate) fn owner(&self, ds: i32) -> Result<Option<Owner>> {
        Ok(self
            .0
            .read()
            .map_err(|poisoned| anyhow!("router poisoned: {poisoned}"))?
            .get(&ds)
            .cloned())
    }

    fn set(&self, ds: i32, owner: Owner) -> Result<()> {
        self.0
            .write()
            .map_err(|poisoned| anyhow!("router poisoned: {poisoned}"))?
            .insert(ds, owner);
        Ok(())
    }

    fn clear(&self, ds: i32, node: NodeId) -> Result<()> {
        let mut map = self
            .0
            .write()
            .map_err(|poisoned| anyhow!("router poisoned: {poisoned}"))?;
        if map.get(&ds).is_some_and(|o| o.node == node) {
            map.remove(&ds);
        }
        Ok(())
    }
}

/// Runs node `node`'s lease keeper for `datasets` until `stop`: acquires
/// expired leases (starting a writer), renews held ones, and stops the
/// writer of a lease it lost. `pool` needs a connection per dataset for
/// the renewals to run side by side ([`lease_connections`]).
pub(crate) fn keep_leases(
    pool: PgPool,
    node: NodeId,
    datasets: Vec<i32>,
    router: Router,
    spec: WriterSpec,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let node_id = format!("node-{node}");
        let mut held: HashMap<i32, (i64, watch::Sender<bool>)> = HashMap::new();
        let mut tick = tokio::time::interval(RENEW_EVERY);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.changed() => {
                    for (ds, (_, writer_stop)) in held.drain() {
                        writer_stop.send_replace(true);
                        router.clear(ds, node)?;
                    }
                    return Ok(());
                }
            }
            let renewals = join_all(held.iter().map(|(&ds, (epoch, _))| {
                let (pool, node_id, epoch) = (&pool, &node_id, *epoch);
                async move {
                    let kept: Result<bool, sqlx::Error> =
                        sqlx::query_scalar("SELECT liberty_write.renew_lease($1, $2, $3)")
                            .bind(ds)
                            .bind(node_id)
                            .bind(epoch)
                            .fetch_one(pool)
                            .await;
                    (ds, kept)
                }
            }))
            .await;
            for (ds, kept) in renewals {
                if !kept? && let Some((_, writer_stop)) = held.remove(&ds) {
                    writer_stop.send_replace(true);
                    router.clear(ds, node)?;
                }
            }
            let free: Vec<i32> = datasets
                .iter()
                .copied()
                .filter(|ds| !held.contains_key(ds))
                .collect();
            let acquired = join_all(free.into_iter().map(|ds| {
                let (pool, node_id) = (&pool, &node_id);
                async move {
                    let epoch: Result<Option<i64>, sqlx::Error> =
                        sqlx::query_scalar("SELECT liberty_write.acquire_lease($1, $2, $3)")
                            .bind(ds)
                            .bind(node_id)
                            .bind(format!("in-process:{node}"))
                            .fetch_one(pool)
                            .await;
                    (ds, epoch)
                }
            }))
            .await;
            for (ds, epoch) in acquired {
                if let Some(epoch) = epoch? {
                    let (writer_stop, writer_rx) = watch::channel(false);
                    let jobs = spawn_writer(spec.clone(), ds, node_id.clone(), epoch, writer_rx);
                    router.set(ds, Owner { node, jobs })?;
                    held.insert(ds, (epoch, writer_stop));
                }
            }
        }
    })
}
