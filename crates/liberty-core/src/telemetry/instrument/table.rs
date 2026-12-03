//! The catalog's rows: one `instruments!` table per kind, and the bucket
//! bounds the histograms share.

use super::{InstrumentKind, InstrumentSpec, Origin};
use crate::telemetry::AttributeKey::{
    DbClientConnectionPoolName, DbClientConnectionState, DbNamespace, DbOperationName,
    DbQuerySummary, DbSystemName, ErrorType, HttpRequestMethod, HttpResponseStatusCode, HttpRoute,
    LibertyCacheLayer, LibertyCacheName, LibertyCacheWrite, LibertyCommitResult, LibertyDataset,
    LibertyEndpointFamily, LibertyGate, LibertyGcResult, LibertyGcStagingResult, LibertyGcVerdict,
    LibertyOutcome, LibertyProject, LibertyPushdownCoverage, LibertyPushdownFallback,
    LibertySchedulerResult, LibertyWebhookResult, LibertyWorker, LibertyWorkerResult, UrlScheme,
};
use crate::telemetry::Unit;

/// Bucket bounds (s) of request latency: the HTTP semconv advice. The SLO
/// thresholds 0.25 s and 1 s are bounds (plan §8).
const HTTP_SECONDS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

/// Bucket bounds (s) of database operations and pool waits: the DB semconv
/// advice.
const DB_SECONDS: &[f64] = &[0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0];

/// Seconds per periodic pass or scheduled retry, spanning subsecond
/// idle polls through maintenance batches and the capped retry delay.
const WORKER_SECONDS: &[f64] = &[0.001, 0.01, 0.1, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 30.0, 60.0];

/// Bucket bounds of evaluation steps: powers of ten up to the default step
/// budget (`QueryLimits::max_steps`, 10⁹).
const STEPS: &[f64] = &[10.0, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9];

/// Bucket bounds (bytes) of HTTP bodies: powers of four from 64 B to
/// 64 MiB (the semantic conventions give no advice), so a small JSON
/// answer and a large upload or export land in different buckets.
const BODY_BYTES: &[f64] = &[
    64.0,
    256.0,
    1024.0,
    4096.0,
    16384.0,
    65536.0,
    262_144.0,
    1_048_576.0,
    4_194_304.0,
    16_777_216.0,
    67_108_864.0,
];

/// Seconds from a commit to its listener event: the listener-lag SLO
/// threshold 1 s is a bound (plan §8); a resume backfill reaches the top.
const LISTEN_LAG_SECONDS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 60.0,
];

/// Seconds from a commit to its webhook delivery: a first attempt lands
/// below a second, retries (`WebhookLimits::retry_delay` apart) up to hours.
const WEBHOOK_LAG_SECONDS: &[f64] = &[
    0.1, 0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 900.0, 3600.0, 21600.0,
];

instruments! {
    /// A monotonic sum the request path adds to.
    Counter Counter {
        TenantRequests = "Requests per admitted tenant pair, by endpoint family and outcome." => (
            "liberty.tenant.requests", Requests, Liberty,
            [LibertyProject, LibertyDataset, LibertyEndpointFamily, LibertyOutcome], &[]);
        TenantOverflow = "Requests from a tenant pair that succeeded after the tenant table was full." => (
            "liberty.tenant.overflow", Requests, Liberty, [], &[]);
        TenantResponseBytes = "API response body bytes per tenant pair." => (
            "liberty.tenant.response.bytes", Bytes, Liberty, [LibertyProject, LibertyDataset], &[]);
        TenantQuerySteps = "Evaluation steps spent per tenant pair." => (
            "liberty.tenant.query.steps", Steps, Liberty, [LibertyProject, LibertyDataset], &[]);
        AdmissionRefused = "Work refused or timed out at an admission gate (429, 503 and 504); the compute gate counts shed jobs." => (
            "liberty.admission.refused", Requests, Liberty, [LibertyGate], &[]);
        QueryScans = "Query scans, by how much of each the database answered exactly." => (
            "liberty.query.scans", Scans, Liberty,
            [LibertyPushdownCoverage, LibertyPushdownFallback], &[]);
        DbConnectionTimeouts = "Connection acquires that timed out." => (
            "db.client.connection.timeouts", Timeouts, SemconvDevelopment,
            [DbClientConnectionPoolName], &[]);
        ImportAttempts = "Import commands by outcome: complete, failed report or command error." => (
            "liberty.import.attempts", Attempts, Liberty, [LibertyOutcome], &[]);
        ImportWrites = "Document writes committed by this import, excluding previous runs and asset uploads." => (
            "liberty.import.writes", Writes, Liberty, [], &[]);
        ImportAssetFiles = "Archive asset files processed, including refused, existing and unreferenced files." => (
            "liberty.import.asset.files", Objects, Liberty, [], &[]);
        ReleaseAttempts = "Scheduled release attempts in completed passes. Failures include retryable and terminal attempts. Cleaned means a stale schedule." => (
            "liberty.release.scheduler.attempts", Attempts, Liberty, [LibertySchedulerResult], &[]);
        GcSweeps = "Blob garbage-collection sweeps, by whether they ran to the end." => (
            "liberty.gc.sweeps", Sweeps, Liberty, [LibertyGcResult], &[]);
        GcVerdicts = "Blobs the garbage collector decided on, by verdict." => (
            "liberty.gc.verdicts", Blobs, Liberty, [LibertyGcVerdict], &[]);
        GcObjectFailures = "Blobs whose objects the garbage collector could not delete (a later sweep resumes them)." => (
            "liberty.gc.object_failures", Blobs, Liberty, [], &[]);
        GcStaging = "Stale staging uploads the garbage collector deleted or failed to delete." => (
            "liberty.gc.staging", Objects, Liberty, [LibertyGcStagingResult], &[]);
        LogSuppressed = "Warn and error events not written: their call site was over its rate." => (
            "liberty.log.suppressed", Events, Liberty, [], &[]);
        LogDropped = "Log lines dropped: the stdout buffer was full." => (
            "liberty.log.dropped", Lines, Liberty, [], &[]);
    }
}

instruments! {
    /// A distribution the request path records into.
    Histogram Histogram {
        HttpServerRequestDuration = "Duration of HTTP server requests." => (
            "http.server.request.duration", Seconds, SemconvStable,
            [HttpRequestMethod, HttpRoute, HttpResponseStatusCode, ErrorType], HTTP_SECONDS);
        TenantRequestDuration = "Duration of requests per admitted tenant pair." => (
            "liberty.tenant.request.duration", Seconds, Liberty,
            [LibertyProject, LibertyDataset], HTTP_SECONDS);
        WorkerPassDuration = "Duration of completed or failed database worker passes, excluding sleep. More work means another batch may be ready." => (
            "liberty.worker.pass.duration", Seconds, Liberty, [LibertyWorker, LibertyWorkerResult], WORKER_SECONDS);
        WorkerBackoff = "Retry delay scheduled after a database worker pass error. Shutdown may interrupt the wait." => (
            "liberty.worker.backoff", Seconds, Liberty, [LibertyWorker], WORKER_SECONDS);
        QuerySteps = "Evaluation steps one query spent." => (
            "liberty.query.steps", Steps, Liberty, [], STEPS);
        DbOperationDuration = "Duration of database client operations." => (
            "db.client.operation.duration", Seconds, SemconvStable,
            [DbSystemName, DbNamespace, DbOperationName, DbQuerySummary, ErrorType], DB_SECONDS);
        DbConnectionWaitTime = "Time it took to obtain an open connection from the pool." => (
            "db.client.connection.wait_time", Seconds, SemconvDevelopment,
            [DbClientConnectionPoolName], DB_SECONDS);
        HttpServerRequestBodySize = "Size of HTTP server request bodies, from their Content-Length (a request without one is not recorded)." => (
            "http.server.request.body.size", Bytes, SemconvDevelopment,
            [HttpRequestMethod, HttpRoute, HttpResponseStatusCode, ErrorType], BODY_BYTES);
        HttpServerResponseBodySize = "Size of HTTP server response bodies whose length is known when the response starts (a stream is not recorded)." => (
            "http.server.response.body.size", Bytes, SemconvDevelopment,
            [HttpRequestMethod, HttpRoute, HttpResponseStatusCode, ErrorType], BODY_BYTES);
        CommitDuration = "Duration of document commits, by result; the count with result `conflict` is the write conflict rate." => (
            "liberty.commit.duration", Seconds, Liberty, [LibertyCommitResult], DB_SECONDS);
        ListenDeliveryLag = "Seconds from a transaction's commit to its listener event being handed to the connection, per event (a resume backfill counts its age)." => (
            "liberty.listen.delivery_lag", Seconds, Liberty, [], LISTEN_LAG_SECONDS);
        WebhookAttemptDuration = "Duration of webhook delivery attempts, by result and, when one failed, its class." => (
            "liberty.webhook.attempt.duration", Seconds, Liberty,
            [LibertyWebhookResult, ErrorType], WORKER_SECONDS);
        WebhookDeliveryLag = "Seconds from a transaction's commit to the delivery of its webhook message, retries included." => (
            "liberty.webhook.delivery.lag", Seconds, Liberty, [], WEBHOOK_LAG_SECONDS);
    }
}

instruments! {
    /// A current value read from a snapshot at collection time.
    ObservableUpDownCounter ObservableUpDownCounter {
        AdmissionInUse = "Slots of an admission gate in use." => (
            "liberty.admission.in_use", Slots, Liberty, [LibertyGate], &[]);
        AdmissionCapacity = "Slots of an admission gate." => (
            "liberty.admission.capacity", Slots, Liberty, [LibertyGate], &[]);
        DbConnectionCount = "Connections currently in the given state." => (
            "db.client.connection.count", Connections, SemconvDevelopment,
            [DbClientConnectionState, DbClientConnectionPoolName], &[]);
        DbConnectionLimit = "The most open connections the pool allows." => (
            "db.client.connection.limit", Connections, SemconvDevelopment,
            [DbClientConnectionPoolName], &[]);
        DbConnectionPendingRequests = "Requests waiting for an open connection." => (
            "db.client.connection.pending_requests", Requests, SemconvDevelopment,
            [DbClientConnectionPoolName], &[]);
        TransformCacheMemory = "Bytes the in-memory transform cache holds, with per-entry overhead." => (
            "liberty.transform_cache.memory", Bytes, Liberty, [], &[]);
        SequencerHalted = "Datasets whose log stamping halted on this node (OL900); not 0 needs an operator." => (
            "liberty.sequencer.halted", Datasets, Liberty, [], &[]);
        HttpServerActiveRequests = "HTTP server requests in progress (until the response head is returned)." => (
            "http.server.active_requests", Requests, SemconvDevelopment,
            [HttpRequestMethod, UrlScheme], &[]);
        RuntimeTasks = "Tasks alive on the server's async runtime." => (
            "liberty.runtime.tasks", Tasks, Liberty, [], &[]);
        RuntimeGlobalQueueDepth = "Tasks waiting in the async runtime's global queue; a value that keeps growing means the workers cannot keep up." => (
            "liberty.runtime.global_queue.depth", Tasks, Liberty, [], &[]);
        ProcessMemoryUsage = "The process's resident memory (RSS)." => (
            "process.memory.usage", Bytes, SemconvDevelopment, [], &[]);
    }
}

instruments! {
    /// A cumulative sum read from an existing counter at collection time.
    ObservableCounter ObservableCounter {
        OtlpRequestFailures = "OTLP HTTP attempts across all signals that failed in transport or returned a non-2xx status. Each retry counts separately." => (
            "liberty.otlp.request_failures", Requests, Liberty, [], &[]);
        TransformCacheHits = "Transform cache answers, by the layer that answered." => (
            "liberty.transform_cache.hits", Hits, Liberty, [LibertyCacheLayer], &[]);
        TransformCacheRenders = "Transforms rendered because no cache layer had them." => (
            "liberty.transform_cache.renders", Renders, Liberty, [], &[]);
        TransformCacheWrites = "Background writes of renders to the derived layer, by outcome." => (
            "liberty.transform_cache.writes", Writes, Liberty, [LibertyCacheWrite], &[]);
        CacheHits = "Lookups a per-node cache answered (a cached refusal included), by cache." => (
            "liberty.cache.hits", Hits, Liberty, [LibertyCacheName], &[]);
        CacheMisses = "Lookups a per-node cache could not answer, so a database read or a compile followed, by cache." => (
            "liberty.cache.misses", Misses, Liberty, [LibertyCacheName], &[]);
        CacheEvictions = "Entries a per-node cache dropped for its size or time-to-live bound (not invalidations), by cache." => (
            "liberty.cache.evictions", Entries, Liberty, [LibertyCacheName], &[]);
    }
}

instruments! {
    /// A current value read at collection time that does not sum.
    ObservableGauge ObservableGauge {
        HostCpuRatio = "Fraction of host CPU capacity in use across all cores." => (
            "liberty.host.cpu.ratio", Ratio, Liberty, [], &[]);
        HostMemoryRatio = "Fraction of physical host memory in use." => (
            "liberty.host.memory.ratio", Ratio, Liberty, [], &[]);
        GcLastSweep = "Seconds since the last blob garbage-collection sweep that ran to the end (a stopped sweep does not reset it; absent until the first completes, so alert on absence too)." => (
            "liberty.gc.last_sweep", Seconds, Liberty, [], &[]);
    }
}
