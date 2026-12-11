//! `instance.metrics`: point-in-time server, host, pool, real-time, cache, and
//! write-queue health snapshot for instance administrators.
//!
//! Process/host/pool/in-memory telemetry comes through the [`MetricsReader`]
//! port (at collection time or on demand, off the hot request paths). Queue counts
//! are read on the call's transaction with an instance-scoped bounded probe.
//! Human review: auth (instance administrator only).

pub(super) mod history;

use liberty_core::ManagementLimits;
use liberty_store::{ManageCatalog, PoolStats, QueueHealthRow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{Call, ManageTx, ReadCommand};

/// `instance.metrics`: live server and runtime telemetry snapshot.
#[derive(Default, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Metrics {}

/// Process resource usage of the responding Liberty node.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMetrics {
    /// Seconds since this process started.
    pub uptime_seconds: u64,
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// Virtual memory size in bytes.
    pub virtual_bytes: u64,
    /// Process CPU usage percentage (can exceed 100 on multi-core hosts).
    pub cpu_percent: f32,
}

/// Native host pressure level, independent of how much RAM is occupied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MemoryPressure {
    /// The kernel reports normal pressure.
    Normal,
    /// The kernel reports elevated pressure.
    Warning,
    /// The kernel reports critical pressure.
    Critical,
}

/// Host memory, CPU, and load-average snapshot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostMetrics {
    /// Host RAM currently used, in bytes.
    pub memory_used_bytes: u64,
    /// Host total RAM, in bytes.
    pub memory_total_bytes: u64,
    /// Swap in use, in bytes. Absent when unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_used_bytes: Option<u64>,
    /// Current swap capacity in bytes, including zero on swapless hosts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_total_bytes: Option<u64>,
    /// Bytes used by the memory compressor, already part of RAM usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compressed_bytes: Option<u64>,
    /// Kernel pressure level where available. Never inferred from utilization.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressure: Option<MemoryPressure>,
    /// Linux memory PSI some avg10, percentage of time at least one task stalled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stall_percent: Option<f64>,
    /// Logical CPU count visible to this host.
    pub cpu_count: u32,
    /// Aggregate host CPU usage percentage (`0.0..=100.0`).
    pub cpu_usage_percent: f32,
    /// 1-minute system load average.
    pub load_avg_1m: f64,
    /// 5-minute system load average.
    pub load_avg_5m: f64,
    /// 15-minute system load average.
    pub load_avg_15m: f64,
}

/// Occupancy snapshot of one PostgreSQL connection pool.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolUsage {
    /// Connections currently checked out.
    pub used: u32,
    /// Connections open and idle in the pool.
    pub idle: u32,
    /// Configured maximum connections.
    pub max: u32,
    /// Callers currently waiting for a connection.
    pub pending: u64,
}

impl From<PoolStats> for PoolUsage {
    fn from(stats: PoolStats) -> Self {
        Self {
            used: stats.used,
            idle: stats.idle,
            max: stats.max,
            pending: stats.pending,
        }
    }
}

/// Primary and write-commit PostgreSQL pool snapshots.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolMetrics {
    /// Main query and management connection pool.
    pub primary: PoolUsage,
    /// Dedicated write-path commit connection pool.
    pub commit: PoolUsage,
}

/// Real-time connections and request admission gate occupancy on a `serve` node.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeMetrics {
    /// Active SSE listener streams.
    pub active_listeners: u64,
    /// Configured maximum SSE listener streams.
    pub max_listeners: u64,
    /// Active Studio live presence WebSocket subscribers.
    pub active_presence_sockets: u64,
    /// Active Studio live presence dataset rooms.
    pub active_presence_rooms: u64,
    /// Concurrent HTTP requests currently admitted.
    pub requests_in_use: u64,
    /// Configured maximum concurrent HTTP requests.
    pub requests_max: u64,
    /// Concurrent GROQ query slots currently held.
    pub query_slots_in_use: u64,
    /// Configured maximum concurrent GROQ query slots.
    pub query_slots_max: u64,
}

/// Compiled GROQ query cache utilization and lookup counters.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueryCacheMetrics {
    /// Compiled queries currently resident in the cache.
    pub entries: u64,
    /// Estimated memory weight of resident queries, in bytes.
    pub weight_bytes: u64,
    /// Configured memory weight budget, in bytes.
    pub max_weight_bytes: u64,
    /// Cumulative cache hits since startup.
    pub hits: u64,
    /// Cumulative cache misses since startup.
    pub misses: u64,
    /// Cumulative evictions since startup.
    pub evictions: u64,
}

/// Instance-wide database queue and webhook backlog counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueHealthMetrics {
    /// Committed transactions awaiting sequencing (`txn_pending`).
    pub pending_txns: u64,
    /// Sequencer batches awaiting durable flush (`sequencer_pending_flush`).
    pub unflushed_sequencer_batches: u64,
    /// Webhook messages queued, sending, or awaiting retry.
    pub webhook_pending: u64,
    /// Webhook messages in terminal failure.
    pub webhook_failed: u64,
    /// Whether any count reached the bounded probe cap.
    pub capped: bool,
}

impl From<QueueHealthRow> for QueueHealthMetrics {
    fn from(row: QueueHealthRow) -> Self {
        Self {
            pending_txns: row.pending_txns,
            unflushed_sequencer_batches: row.unflushed_sequencer_batches,
            webhook_pending: row.webhook_pending,
            webhook_failed: row.webhook_failed,
            capped: row.capped,
        }
    }
}

/// In-process metrics sampled by a [`MetricsReader`] adapter.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ProcessRuntimeSample {
    /// Process resource utilization.
    pub process: ProcessMetrics,
    /// Host memory, CPU, and load averages.
    pub host: HostMetrics,
    /// Database connection pool occupancy.
    pub pools: PoolMetrics,
    /// Real-time listeners, presence, and admission slots (`None` on a standalone console process).
    pub realtime: Option<RealtimeMetrics>,
    /// Compiled GROQ query cache metrics (`None` on a standalone console process).
    pub query_cache: Option<QueryCacheMetrics>,
}

/// Latest backup job status reported by an external operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BackupState {
    /// The job started and has yet to report an outcome.
    Running,
    /// The job finished its integrity checks.
    Completed,
    /// The job reported a failure.
    Failed,
    /// The configured status file is missing, invalid or unreadable.
    Unavailable,
}

/// A status report contains no paths, credentials or job output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupReport {
    /// The latest reported state.
    pub state: BackupState,
    /// Start of the latest attempt.
    #[schemars(with = "Option<String>")]
    pub started_at: Option<liberty_core::Timestamp>,
    /// End of a completed attempt.
    #[schemars(with = "Option<String>")]
    pub completed_at: Option<liberty_core::Timestamp>,
}

/// Port for sampling in-process host, process, pool, real-time, and cache metrics.
pub trait MetricsReader: Send + Sync {
    /// Samples runtime metrics at telemetry collection time or for an `instance.metrics` read.
    fn sample(&self) -> ProcessRuntimeSample;

    /// Read the cached operator report when monitoring is configured.
    fn backup(&self) -> Option<BackupReport> {
        None
    }
}

/// Full runtime telemetry snapshot answered by `instance.metrics`.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMetricsSnapshot {
    /// Process resource utilization.
    pub process: ProcessMetrics,
    /// Host memory, CPU, and load averages.
    pub host: HostMetrics,
    /// Database connection pool occupancy.
    pub pools: PoolMetrics,
    /// Real-time listeners, presence, and admission slots (`null` when read from a standalone console process).
    pub realtime: Option<RealtimeMetrics>,
    /// Compiled GROQ query cache metrics (`null` when read from a standalone console process).
    pub query_cache: Option<QueryCacheMetrics>,
    /// Instance-wide write-queue and webhook backlog counts from PostgreSQL.
    pub queues: QueueHealthMetrics,
    /// Latest backup status, if the operator configured a report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupReport>,
}

impl ReadCommand for Metrics {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let sample = call
            .metrics()
            .map_or_else(ProcessRuntimeSample::default, MetricsReader::sample);
        let queues = ManageCatalog::queue_health(
            tx.conn(),
            call.scope(),
            ManagementLimits::OVERVIEW_COUNT_CAP,
        )
        .await?;
        Ok(RuntimeMetricsSnapshot {
            process: sample.process,
            host: sample.host,
            pools: sample.pools,
            realtime: sample.realtime,
            query_cache: sample.query_cache,
            queues: queues.into(),
            backup: call.metrics().and_then(MetricsReader::backup),
        })
    }
}
