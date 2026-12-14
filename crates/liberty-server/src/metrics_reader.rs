//! Runtime measurements, shared by live Console reads and OTLP collection.
//! Neither samples the OS on the API request path.
//!
//! - `history`: bounded retrieval and caching of retained metrics.
//! - `promql`: fixed queries derived from the telemetry catalog.
//! - `memory`: native host pressure, compression and swap counters.
//! - `backup`: the external backup job status cache.
//! - `alerts`: incident detection over cached observations and delivery tracking.

pub(crate) mod alerts;
mod backup;
mod history;
mod memory;
mod promql;

pub(crate) use history::HistoryReader;

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use liberty_api::{AdmissionGates, AppState, GateKind};
use liberty_groq::QueryCache;
use liberty_listen::PresenceHub;
use liberty_manage::instance::{
    HostMetrics, MetricsReader, PoolMetrics, ProcessMetrics, ProcessRuntimeSample,
    QueryCacheMetrics, RealtimeMetrics,
};
use liberty_store::Store;
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System,
};

/// Live `serve`-node handles attached once [`AppState`] is constructed.
struct LiveNodeMetrics {
    admission: AdmissionGates,
    presence: PresenceHub,
    queries: Arc<QueryCache>,
    max_query_cache_bytes: u64,
}

/// Minimum interval between `sysinfo` process/host refreshes so rapid polling
/// avoids redundant OS syscalls and sub-200ms zero-delta CPU noise.
const SYSTEM_SAMPLE_TTL: Duration = Duration::from_secs(1);

struct CachedSystem {
    sys: System,
    cached: Option<(Instant, ProcessMetrics, HostMetrics)>,
}

/// Samples process, host, Postgres pool, and (when attached) live `serve` node
/// metrics on demand.
pub(crate) struct SystemMetricsReader {
    started_at: Instant,
    store: Store,
    pid: Option<Pid>,
    sys: Mutex<CachedSystem>,
    live: OnceLock<LiveNodeMetrics>,
    backup: Mutex<Option<liberty_manage::instance::BackupReport>>,
}

impl SystemMetricsReader {
    /// Creates a reader bound to `store` and the current process.
    pub(crate) fn new(store: Store) -> Self {
        let mut sys = System::new();
        // Prime CPU counters once so the first on-demand sample has a valid delta.
        sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_cpu_usage());
        let pid = match sysinfo::get_current_pid() {
            Ok(pid) => Some(pid),
            Err(reason) => {
                tracing::warn!(%reason, "cannot read current process id for runtime metrics");
                None
            }
        };
        if let Some(pid) = pid {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                false,
                ProcessRefreshKind::nothing().with_memory().with_cpu(),
            );
        }
        Self {
            started_at: Instant::now(),
            store,
            pid,
            sys: Mutex::new(CachedSystem { sys, cached: None }),
            live: OnceLock::new(),
            backup: Mutex::new(None),
        }
    }

    /// Attaches live `serve`-node admission, presence, and query-cache handles.
    pub(crate) fn attach_live(&self, state: &AppState, max_query_cache_bytes: u64) {
        let live = LiveNodeMetrics {
            admission: state.admission_gates(),
            presence: state.presence().clone(),
            queries: Arc::clone(state.compiled_queries()),
            max_query_cache_bytes,
        };
        if self.live.set(live).is_err() {
            tracing::warn!("live runtime metrics handles were already attached");
        }
    }

    pub(crate) fn sample_system(&self) -> (ProcessMetrics, HostMetrics) {
        let mut guard = self.sys.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some((at, process, host)) = guard.cached
            && now.duration_since(at) < SYSTEM_SAMPLE_TTL
        {
            return (process, host);
        }
        let sys = &mut guard.sys;
        sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram().with_swap());
        sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_cpu_usage());
        if let Some(pid) = self.pid {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                false,
                ProcessRefreshKind::nothing().with_memory().with_cpu(),
            );
        }
        let process = match self.pid.and_then(|pid| sys.process(pid)) {
            Some(proc) => ProcessMetrics {
                uptime_seconds: self.started_at.elapsed().as_secs(),
                rss_bytes: proc.memory(),
                virtual_bytes: proc.virtual_memory(),
                cpu_percent: proc.cpu_usage(),
            },
            None => ProcessMetrics {
                uptime_seconds: self.started_at.elapsed().as_secs(),
                rss_bytes: 0,
                virtual_bytes: 0,
                cpu_percent: 0.0,
            },
        };
        let load = System::load_average();
        #[expect(clippy::cast_possible_truncation, reason = "clamped to u32::MAX")]
        let cpu_count = sys.cpus().len().min(u32::MAX as usize) as u32;
        let mut host = HostMetrics {
            memory_used_bytes: sys.used_memory(),
            memory_total_bytes: sys.total_memory(),
            cpu_count,
            cpu_usage_percent: sys.global_cpu_usage(),
            load_avg_1m: load.one,
            load_avg_5m: load.five,
            load_avg_15m: load.fifteen,
            ..HostMetrics::default()
        };
        memory::sample(sys, &mut host);
        guard.cached = Some((now, process, host));
        (process, host)
    }

    fn sample_live(&self) -> (Option<RealtimeMetrics>, Option<QueryCacheMetrics>) {
        let Some(live) = self.live.get() else {
            return (None, None);
        };
        let mut rt = RealtimeMetrics::default();
        for snap in live.admission.snapshots() {
            match snap.gate {
                GateKind::Listeners => {
                    rt.active_listeners = snap.in_use as u64;
                    rt.max_listeners = snap.capacity as u64;
                }
                GateKind::Requests => {
                    rt.requests_in_use = snap.in_use as u64;
                    rt.requests_max = snap.capacity as u64;
                }
                GateKind::QuerySlot => {
                    rt.query_slots_in_use = snap.in_use as u64;
                    rt.query_slots_max = snap.capacity as u64;
                }
                _ => {}
            }
        }
        let presence = live.presence.stats();
        rt.active_presence_sockets = presence.active_sockets;
        rt.active_presence_rooms = presence.active_rooms;
        let tally = live.queries.stats();
        let cache = QueryCacheMetrics {
            entries: live.queries.len() as u64,
            weight_bytes: live.queries.weight(),
            max_weight_bytes: live.max_query_cache_bytes,
            hits: tally.hits,
            misses: tally.misses,
            evictions: tally.evictions,
        };
        (Some(rt), Some(cache))
    }
}

impl MetricsReader for SystemMetricsReader {
    fn backup(&self) -> Option<liberty_manage::instance::BackupReport> {
        *self.backup.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sample(&self) -> ProcessRuntimeSample {
        let (process, host) = self.sample_system();
        let pools = PoolMetrics {
            primary: self.store.pool_stats().into(),
            commit: self.store.commit_pool_stats().into(),
        };
        let (realtime, query_cache) = self.sample_live();
        ProcessRuntimeSample {
            process,
            host,
            pools,
            realtime,
            query_cache,
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::DatabaseLimits;
    use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};

    use super::*;

    #[tokio::test]
    async fn samples_process_host_and_pool_metrics_without_live_node() {
        let config = StoreConfig::new(
            DatabaseUrl::new("postgres://unused@127.0.0.1:1/unused".to_owned()),
            &DatabaseLimits::DEFAULT,
            StoreOptions::TEST,
        );
        let store = Store::connect_lazy(&config).unwrap();
        let reader = SystemMetricsReader::new(store);
        let sample = reader.sample();
        assert!(sample.host.memory_total_bytes > 0);
        assert!(sample.host.cpu_count >= 1);
        assert!(sample.process.rss_bytes > 0);
        assert!(sample.pools.primary.max > 0);
        assert!(sample.pools.commit.max > 0);
        assert!(sample.realtime.is_none());
        assert!(sample.query_cache.is_none());
        let cached = reader.sample();
        assert_eq!(cached.process.rss_bytes, sample.process.rss_bytes);
        assert_eq!(cached.host, sample.host);
        assert!(sample.host.swap_used_bytes <= sample.host.swap_total_bytes);
    }
}
