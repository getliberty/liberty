//! Deterministic counters, meaningful on a busy machine: per-database
//! transaction and row counts (`pg_stat_database`), and the WAL records,
//! bytes, full-page images, writes and fsyncs of this run's own backends
//! (PostgreSQL 18 per-backend statistics), as deltas between two snapshots
//! taken after the backends flushed (`IDLE_FLUSH`, `flush_now`).
//! Cluster-wide WAL (`pg_stat_wal`, walwriter fsyncs) is shown separately:
//! on a shared server it includes other databases.

use std::time::Duration;

use anyhow::Result;
use sqlx::PgConnection;

use crate::setup::Backends;

/// A backend that flushed its statistics less than a second ago and then
/// goes idle flushes the rest only after `PGSTAT_IDLE_INTERVAL` (10 s).
/// A snapshot after a load waits this long, unless every connection was
/// asked to flush (`flush_now`).
pub(crate) const IDLE_FLUSH: Duration = Duration::from_secs(11);

/// Makes the backend behind `conn` flush its statistics when it goes idle
/// (right after this statement), then gives it a moment to do so.
pub(crate) async fn flush_now<'c, E>(conn: E) -> Result<()>
where
    E: sqlx::PgExecutor<'c>,
{
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(conn)
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(())
}

/// One snapshot (cumulative values).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counters {
    pub(crate) xact_commit: i64,
    pub(crate) xact_rollback: i64,
    pub(crate) tup_inserted: i64,
    pub(crate) tup_updated: i64,
    pub(crate) tup_deleted: i64,
    pub(crate) tup_hot_updated: i64,
    /// Our backends: WAL records, full-page images, bytes, WAL writes, fsyncs.
    pub(crate) wal_records: f64,
    pub(crate) wal_fpi: f64,
    pub(crate) wal_bytes: f64,
    pub(crate) wal_writes: f64,
    pub(crate) wal_fsyncs: f64,
    /// Cluster-wide: WAL bytes, and fsyncs by the walwriter.
    pub(crate) cluster_wal_bytes: f64,
    pub(crate) walwriter_fsyncs: f64,
    /// Cluster-wide WAL fsyncs and their time in ms (`pg_stat_io`, every
    /// backend type; the time needs `track_wal_io_timing`).
    pub(crate) io_wal_fsyncs: f64,
    pub(crate) io_wal_fsync_ms: f64,
}

impl Counters {
    /// Reads every counter (`conn` must be on the bench database).
    pub(crate) async fn read(conn: &mut PgConnection, backends: &Backends) -> Result<Self> {
        let pids = backends.pids()?;
        let row: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT xact_commit, xact_rollback, tup_inserted, tup_updated, tup_deleted,
                    (SELECT coalesce(sum(n_tup_hot_upd), 0)::int8 FROM pg_stat_user_tables)
               FROM pg_stat_database WHERE datname = current_database()",
        )
        .fetch_one(&mut *conn)
        .await?;
        let own: (f64, f64, f64, f64, f64) = sqlx::query_as(
            "SELECT coalesce(sum(w.wal_records), 0)::float8, coalesce(sum(w.wal_fpi), 0)::float8,
                    coalesce(sum(w.wal_bytes), 0)::float8,
                    coalesce(sum(io.writes), 0)::float8, coalesce(sum(io.fsyncs), 0)::float8
               FROM unnest($1::int4[]) AS b(pid)
               JOIN pg_stat_activity a ON a.pid = b.pid
               CROSS JOIN LATERAL pg_stat_get_backend_wal(b.pid) AS w
               LEFT JOIN LATERAL (SELECT writes, fsyncs FROM pg_stat_get_backend_io(b.pid)
                                   WHERE object = 'wal' AND context = 'normal') AS io ON true",
        )
        .bind(&pids)
        .fetch_one(&mut *conn)
        .await?;
        let cluster: (f64, f64, f64, f64) = sqlx::query_as(
            "SELECT (SELECT wal_bytes::float8 FROM pg_stat_wal),
                    coalesce((SELECT sum(fsyncs)::float8 FROM pg_stat_io
                               WHERE backend_type = 'walwriter' AND object = 'wal'), 0),
                    coalesce((SELECT sum(fsyncs)::float8 FROM pg_stat_io WHERE object = 'wal'), 0),
                    coalesce((SELECT sum(fsync_time)::float8 FROM pg_stat_io WHERE object = 'wal'), 0)",
        )
        .fetch_one(&mut *conn)
        .await?;
        Ok(Self {
            xact_commit: row.0,
            xact_rollback: row.1,
            tup_inserted: row.2,
            tup_updated: row.3,
            tup_deleted: row.4,
            tup_hot_updated: row.5,
            wal_records: own.0,
            wal_fpi: own.1,
            wal_bytes: own.2,
            wal_writes: own.3,
            wal_fsyncs: own.4,
            cluster_wal_bytes: cluster.0,
            walwriter_fsyncs: cluster.1,
            io_wal_fsyncs: cluster.2,
            io_wal_fsync_ms: cluster.3,
        })
    }

    /// `self - before`.
    pub(crate) fn since(&self, before: &Self) -> Self {
        Self {
            xact_commit: self.xact_commit - before.xact_commit,
            xact_rollback: self.xact_rollback - before.xact_rollback,
            tup_inserted: self.tup_inserted - before.tup_inserted,
            tup_updated: self.tup_updated - before.tup_updated,
            tup_deleted: self.tup_deleted - before.tup_deleted,
            tup_hot_updated: self.tup_hot_updated - before.tup_hot_updated,
            wal_records: self.wal_records - before.wal_records,
            wal_fpi: self.wal_fpi - before.wal_fpi,
            wal_bytes: self.wal_bytes - before.wal_bytes,
            wal_writes: self.wal_writes - before.wal_writes,
            wal_fsyncs: self.wal_fsyncs - before.wal_fsyncs,
            cluster_wal_bytes: self.cluster_wal_bytes - before.cluster_wal_bytes,
            walwriter_fsyncs: self.walwriter_fsyncs - before.walwriter_fsyncs,
            io_wal_fsyncs: self.io_wal_fsyncs - before.io_wal_fsyncs,
            io_wal_fsync_ms: self.io_wal_fsync_ms - before.io_wal_fsync_ms,
        }
    }

    /// Mean WAL fsync time over the run, ms (`None`: no fsync, or no timing).
    pub(crate) fn wal_fsync_mean_ms(&self) -> Option<f64> {
        (self.io_wal_fsyncs > 0.0 && self.io_wal_fsync_ms > 0.0)
            .then(|| self.io_wal_fsync_ms / self.io_wal_fsyncs)
    }

    /// WPD §12's `f99` when no p99 is available: the `pg_stat_io` WAL
    /// fsync average × 3.
    pub(crate) fn f99_ms(&self) -> Option<f64> {
        self.wal_fsync_mean_ms().map(|mean| 3.0 * mean)
    }

    /// Report lines, per committed write transaction where it makes sense.
    pub(crate) fn lines(&self, committed: u64) -> Vec<String> {
        let per = |x: f64| {
            if committed == 0 {
                0.0
            } else {
                x / committed as f64
            }
        };
        let rows = (self.tup_inserted + self.tup_updated + self.tup_deleted) as f64;
        vec![
            format!(
                "database: {} commits, {} rollbacks; rows inserted/updated/deleted {}/{}/{} (HOT updates {})",
                self.xact_commit,
                self.xact_rollback,
                self.tup_inserted,
                self.tup_updated,
                self.tup_deleted,
                self.tup_hot_updated
            ),
            format!("rows touched per write transaction: {:.2}", per(rows)),
            format!(
                "own backends: WAL {:.0} B/tx ({:.1} records, {:.3} FPI per tx); WAL fsyncs {:.0} ({:.3} per tx; {:.2} tx per own flush)",
                per(self.wal_bytes),
                per(self.wal_records),
                per(self.wal_fpi),
                self.wal_fsyncs,
                per(self.wal_fsyncs),
                if self.wal_fsyncs > 0.0 {
                    committed as f64 / self.wal_fsyncs
                } else {
                    0.0
                }
            ),
            format!(
                "cluster-wide (includes other databases on a shared server): WAL {:.0} B/tx; walwriter fsyncs {:.0}",
                per(self.cluster_wal_bytes),
                self.walwriter_fsyncs
            ),
            format!(
                "WAL fsync (pg_stat_io, cluster): {:.0} fsyncs, {:.1} ms in total; mean {}; f99 (WPD §12: mean × 3) {}",
                self.io_wal_fsyncs,
                self.io_wal_fsync_ms,
                ms_or_none(self.wal_fsync_mean_ms()),
                ms_or_none(self.f99_ms())
            ),
        ]
    }
}

fn ms_or_none(value: Option<f64>) -> String {
    value.map_or_else(
        || "n/a (no fsync or no timing)".to_owned(),
        |ms| format!("{ms:.3} ms"),
    )
}
