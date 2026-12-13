//! The request path's per-node caches (credentials, grant filters, CORS
//! origins, compiled GROQ): `liberty.cache.{hits,misses,evictions}` by
//! `liberty.cache.name`, read at collection time from each cache's own
//! counts ([`NodeCaches`]), so the request path records nothing.

use liberty_api::AppState;
use liberty_api::telemetry::NodeCaches;
use liberty_core::telemetry::ObservableCounter;

use super::super::pipeline::Pipeline;

/// The cache instruments, each read from the caches of `state`.
const INSTRUMENTS: [ObservableCounter; 3] = [
    ObservableCounter::CacheHits,
    ObservableCounter::CacheMisses,
    ObservableCounter::CacheEvictions,
];

/// Registers the cache instruments on `pipeline` (no-op when metrics are
/// not exported).
pub(super) fn register(pipeline: &mut Pipeline, state: &AppState) {
    for instrument in INSTRUMENTS {
        let caches: NodeCaches = state.node_caches();
        pipeline.observe_counter(instrument, move |emit| caches.points(instrument, emit));
    }
}
