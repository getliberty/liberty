//! The process's own observables, read at collection time (no work on the
//! request path): `http.server.active_requests` from the API's
//! [`ActiveRequests`](liberty_api::telemetry::ActiveRequests) counts,
//! the async runtime's alive tasks and global queue depth (tokio's stable
//! runtime metrics, two atomic loads), and the same cached host and process
//! observations as the live Console.

use std::sync::Arc;

use liberty_api::telemetry::Telemetry;
use liberty_core::telemetry::{ObservableGauge, ObservableUpDownCounter};
use tokio::runtime::Handle;

use super::super::pipeline::Pipeline;
use super::{u64_to_i64, usize_to_i64};
use crate::metrics_reader::SystemMetricsReader;

/// Registers the active-request, runtime and process observables on
/// `pipeline` (no-op when metrics are not exported). Runtime metrics need
/// the runtime `serve` runs on; called outside one, they are not exported
/// and a warning says so.
pub(super) fn register(
    pipeline: &mut Pipeline,
    telemetry: &Telemetry,
    metrics: Arc<SystemMetricsReader>,
) {
    let active = Arc::clone(telemetry.active_requests());
    pipeline.observe_up_down(
        ObservableUpDownCounter::HttpServerActiveRequests,
        move |emit| active.observe(emit),
    );
    match Handle::try_current() {
        Ok(handle) => register_runtime(pipeline, &handle),
        Err(error) => tracing::warn!(
            %error,
            "async runtime metrics are not exported: telemetry was registered outside the runtime"
        ),
    }
    register_system(pipeline, metrics);
}

fn register_runtime(pipeline: &mut Pipeline, handle: &Handle) {
    let tasks = handle.metrics();
    pipeline.observe(ObservableUpDownCounter::RuntimeTasks, move || {
        usize_to_i64(tasks.num_alive_tasks())
    });
    let queue = handle.metrics();
    pipeline.observe(
        ObservableUpDownCounter::RuntimeGlobalQueueDepth,
        move || usize_to_i64(queue.global_queue_depth()),
    );
}

/// Collection and Console reads share one cached OS refresh. Omit
/// unavailable measurements instead of reporting idle hosts.
fn register_system(pipeline: &mut Pipeline, metrics: Arc<SystemMetricsReader>) {
    let process = Arc::clone(&metrics);
    pipeline.observe_up_down(ObservableUpDownCounter::ProcessMemoryUsage, move |emit| {
        let (process, _) = process.sample_system();
        let rss = process.rss_bytes;
        if rss > 0 {
            emit(u64_to_i64(rss), &[]);
        }
    });
    let cpu = Arc::clone(&metrics);
    pipeline.observe_ratio(ObservableGauge::HostCpuRatio, move || {
        let (_, host) = cpu.sample_system();
        (host.cpu_count > 0).then(|| f64::from(host.cpu_usage_percent) / 100.0)
    });
    pipeline.observe_ratio(ObservableGauge::HostMemoryRatio, move || {
        let (_, host) = metrics.sample_system();
        #[expect(
            clippy::cast_precision_loss,
            reason = "RAM occupancy needs only display precision"
        )]
        (host.memory_total_bytes > 0)
            .then(|| host.memory_used_bytes as f64 / host.memory_total_bytes as f64)
    });
}
