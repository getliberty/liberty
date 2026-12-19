//! 10 Hz samples on a dedicated connection: wait events of this database's
//! active sessions, the D* pending backlog and its age, cluster WAL bytes
//! and checkpoints (WPD §12.8). Kept as a series for `--raw-dir` and
//! summarised for the report.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use sqlx::{Connection, PgConnection};
use tokio::task::JoinHandle;

/// The sampling period (10 Hz).
const PERIOD: Duration = Duration::from_millis(100);

/// One sample.
#[derive(Debug, Clone)]
pub(crate) struct Sample {
    /// Milliseconds since sampling started.
    pub(crate) at_ms: u128,
    /// Rows in `txn_pending`.
    pub(crate) pending: i64,
    /// Age of the oldest pending transaction, ms.
    pub(crate) pending_age_ms: f64,
    /// Cluster-wide `pg_stat_wal.wal_bytes` (other databases included).
    pub(crate) wal_bytes: f64,
    /// Checkpoints completed (`pg_stat_checkpointer`), cluster-wide.
    pub(crate) checkpoints: i64,
    /// Dead tuples in `txn_pending` (B10: queue bloat under a long snapshot).
    pub(crate) pending_dead: i64,
    /// Active sessions of this database waiting, by `type:event`.
    pub(crate) waits: Vec<(String, i64)>,
}

/// What the sampler saw.
#[derive(Debug, Default)]
pub(crate) struct Samples {
    pub(crate) series: Vec<Sample>,
    /// Wait-event occurrences summed over all samples.
    pub(crate) waits: BTreeMap<String, i64>,
}

impl Samples {
    /// Largest pending backlog (rows) and oldest pending age (ms).
    pub(crate) fn backlog_max(&self) -> (i64, f64) {
        self.series.iter().fold((0, 0.0), |(rows, age), s| {
            (rows.max(s.pending), age.max(s.pending_age_ms))
        })
    }

    /// Largest dead-tuple count of `txn_pending`.
    pub(crate) fn pending_dead_max(&self) -> i64 {
        self.series.iter().map(|s| s.pending_dead).fold(0, i64::max)
    }

    /// Instants (ms) at which a checkpoint completed during the run.
    pub(crate) fn checkpoint_marks(&self) -> Vec<u128> {
        self.series
            .windows(2)
            .filter(|w| w[1].checkpoints > w[0].checkpoints)
            .map(|w| w[1].at_ms)
            .collect()
    }
}

/// A running sampler; [`Sampler::stop`] returns its samples.
pub(crate) struct Sampler {
    stop: Arc<AtomicBool>,
    task: JoinHandle<Result<Samples>>,
}

impl Sampler {
    /// Starts sampling on `conn`.
    pub(crate) fn start(mut conn: PgConnection, start: Instant) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let task = tokio::spawn(async move {
            let mut out = Samples::default();
            let mut tick = tokio::time::interval(PERIOD);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            while !flag.load(Ordering::Relaxed) {
                tick.tick().await;
                let sample = sample(&mut conn, start).await?;
                for (event, n) in &sample.waits {
                    *out.waits.entry(event.clone()).or_default() += n;
                }
                out.series.push(sample);
            }
            conn.close().await?;
            Ok(out)
        });
        Self { stop, task }
    }

    /// Stops and returns the samples (an error of the sampler is the run's).
    pub(crate) async fn stop(self) -> Result<Samples> {
        self.stop.store(true, Ordering::Relaxed);
        self.task.await?
    }
}

async fn sample(conn: &mut PgConnection, start: Instant) -> Result<Sample> {
    let waits: Vec<(String, i64)> = sqlx::query_as(
        "SELECT wait_event_type || ':' || wait_event, count(*)
           FROM pg_stat_activity
          WHERE datname = current_database() AND state = 'active'
            AND wait_event IS NOT NULL AND pid <> pg_backend_pid()
          GROUP BY 1",
    )
    .fetch_all(&mut *conn)
    .await?;
    // One queue scan per tick, including tuples retained by an old snapshot.
    // The index key is unique. A missing match still counts as pending but
    // contributes no timestamp, as in the separate count and age queries.
    // Dead tuples are summed over the queue's partitions (migration 0122).
    let (pending, pending_age_ms, wal_bytes, checkpoints, pending_dead): (i64, f64, f64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
                coalesce(extract(epoch FROM clock_timestamp() - min(i.committed_at)) * 1000, 0)::float8,
                (SELECT wal_bytes::float8 FROM pg_stat_wal),
                (SELECT num_done FROM pg_stat_checkpointer),
                coalesce((SELECT sum(s.n_dead_tup)::bigint FROM pg_stat_user_tables s
                            JOIN pg_partition_tree('public.txn_pending') t USING (relid)
                           WHERE t.isleaf), 0)
           FROM txn_pending p LEFT JOIN txn_index i USING (dataset_id, txn_id)",
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Sample {
        at_ms: start.elapsed().as_millis(),
        pending,
        pending_age_ms,
        wal_bytes,
        checkpoints,
        pending_dead,
        waits,
    })
}
