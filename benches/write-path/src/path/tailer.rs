//! A node's tailer (WPD §6): wakes on `NOTIFY liberty` or every second,
//! reads the sequenced log after its position with the payload (`txn_seq`
//! ⋈ `txn_index` ⋈ `txn_log`), and reports every event to the probe. It
//! checks that seqs arrive dense and in order; a gap is counted, never
//! skipped silently.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::watch;

use super::sequencer::CHANNEL;
use crate::measure::{NodeId, Probe, RoundTrips};

/// The fallback poll (WPD: 1 s).
const POLL: Duration = Duration::from_secs(1);
/// Events per read.
const PAGE: i64 = 10_000;

/// Gaps and duplicates the tailers saw (must stay 0).
#[derive(Debug, Default)]
pub(crate) struct TailHealth {
    pub(crate) gaps: AtomicU64,
    pub(crate) events: AtomicU64,
}

/// Starts node `node`'s tailer over `datasets`, from their current heads.
pub(crate) async fn start(
    pool: PgPool,
    node: NodeId,
    datasets: Vec<i32>,
    probe: Arc<Probe>,
    health: Arc<TailHealth>,
    mut stop: watch::Receiver<bool>,
) -> Result<tokio::task::JoinHandle<Result<()>>> {
    let mut listener = PgListener::connect_with(&pool)
        .await
        .context("tailer LISTEN connection")?;
    listener.listen(CHANNEL).await?;
    let mut last: HashMap<i32, i64> = HashMap::new();
    for &ds in &datasets {
        let head: i64 = sqlx::query_scalar(
            "SELECT coalesce(max(seq), 0)
               FROM txn_seq
              WHERE dataset_id = $1
                AND seq <= (SELECT liberty_write.durable_seq_ceiling($1))",
        )
        .bind(ds)
        .fetch_one(&pool)
        .await?;
        last.insert(ds, head);
    }
    Ok(tokio::spawn(async move {
        let mut tick = tokio::time::interval(POLL);
        loop {
            let wake: Option<i32> = tokio::select! {
                n = listener.recv() => Some(n?.payload().parse::<i32>().context("NOTIFY payload is not a dataset id")?),
                _ = tick.tick() => None,
                _ = stop.changed() => return Ok(()),
            };
            let targets: Vec<i32> = match wake {
                Some(ds) if last.contains_key(&ds) => vec![ds],
                _ => datasets.clone(),
            };
            for ds in targets {
                let position = last.entry(ds).or_insert(0);
                read(&pool, ds, position, node, &probe, &health).await?;
            }
        }
    }))
}

async fn read(
    pool: &PgPool,
    ds: i32,
    position: &mut i64,
    node: NodeId,
    probe: &Probe,
    health: &TailHealth,
) -> Result<()> {
    loop {
        RoundTrips::bump(&probe.trips.tail);
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "WITH page AS MATERIALIZED (
               SELECT s.seq, s.txn_id
                 FROM txn_seq s
                WHERE s.dataset_id = $1 AND s.seq > $2
                ORDER BY s.seq ASC
                LIMIT $3
             )
             SELECT p.seq, p.txn_id, l.effects::text
               FROM page p
               JOIN txn_index i ON i.dataset_id = $1 AND i.txn_id = p.txn_id
               JOIN txn_log l ON (l.dataset_id, l.txn_id, l.committed_at) = (i.dataset_id, i.txn_id, i.committed_at)
              WHERE p.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
              ORDER BY p.seq",
        )
        .bind(ds)
        .bind(*position)
        .bind(PAGE)
        .fetch_all(pool)
        .await
        .context("tailer read")?;
        let now = Instant::now();
        let full = i64::try_from(rows.len())? == PAGE;
        for (seq, txn, _effects) in rows {
            if seq != *position + 1 {
                health.gaps.fetch_add(1, Ordering::Relaxed);
            }
            *position = seq;
            health.events.fetch_add(1, Ordering::Relaxed);
            probe.observed(&txn, seq, node, now)?;
        }
        if !full {
            return Ok(());
        }
    }
}
