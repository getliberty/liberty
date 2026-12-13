//! The memory budgets' flags ([`MemoryFlags`]) and the budgets `serve`
//! runs with ([`Budgets`]): every budget the operator leaves unset is sized
//! from the host's memory by `liberty_core::MemoryPlan` (audit rows
//! `server/default-budgets-oversubscribe-hosts`,
//! `server/body-memory-fixed-default`), logged once at startup.

use clap::Args;
use liberty_core::{CheckedLimits, MemoryOverrides, MemoryPlan, PlanFit, QueryMemory};

use crate::host_memory::HostMemory;

/// Bytes the memory budgets may hold; each unset one is sized from the
/// host's memory (its container limit, else physical RAM), and `serve`
/// logs the values it uses. The query memory's flag is
/// `LIBERTY_DB_QUERY_MEMORY_MIB` (`DatabaseConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct MemoryFlags {
    /// Bytes request text and its parsed values may hold at once
    /// (`HttpLimits::body_memory`), an eighth per client address (behind a
    /// reverse proxy, the forwarded client: `--trusted-proxies`), raised to
    /// one largest request. At least the largest request once parsed.
    #[arg(long = "body-memory-bytes", env = "LIBERTY_BODY_MEMORY_BYTES")]
    pub(crate) body: Option<u64>,
    /// Bytes all running image decodes may hold together
    /// (`AssetLimits::decode_memory_bytes`). At least one decode at the
    /// pixel limit.
    #[arg(
        long = "asset-decode-memory-bytes",
        env = "LIBERTY_ASSET_DECODE_MEMORY_BYTES"
    )]
    pub(crate) decode: Option<u64>,
    /// Bytes all buffered upload bodies may hold together
    /// (`AssetLimits::upload_memory_bytes`). At least the largest image
    /// upload.
    #[arg(
        long = "asset-upload-memory-bytes",
        env = "LIBERTY_ASSET_UPLOAD_MEMORY_BYTES"
    )]
    pub(crate) upload: Option<u64>,
    /// Bytes of transformed images kept in memory
    /// (`AssetLimits::l1_cache_bytes`).
    #[arg(
        long = "asset-transform-cache-bytes",
        env = "LIBERTY_ASSET_TRANSFORM_CACHE_BYTES"
    )]
    pub(crate) transform_cache: Option<u64>,
}

impl MemoryFlags {
    /// The budgets these flags (and `query`, the query memory's flag) fix.
    pub(crate) fn overrides(&self, query: Option<u64>) -> MemoryOverrides {
        MemoryOverrides {
            query,
            body: self.body,
            decode: self.decode,
            upload: self.upload,
            transform_cache: self.transform_cache,
        }
    }
}

/// The limits `serve` runs with, checked once (`Limits::check`), and the
/// memory plan they were sized by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budgets {
    /// Every limit, its memory budgets from `plan`.
    pub(crate) limits: CheckedLimits,
    /// The plan, its query memory included.
    pub(crate) plan: MemoryPlan,
    /// Where the host's memory came from.
    pub(crate) host: HostMemory,
}

impl Budgets {
    /// All query evaluations together, split over the query slots by the
    /// API state.
    pub(crate) fn query_memory(&self) -> QueryMemory {
        self.plan.query
    }

    /// Logs the plan once: its values and where the host's memory came
    /// from, and a warning naming the smallest host that fits when the
    /// request limits' floors exceed this one.
    pub(crate) fn log(&self) {
        let plan = &self.plan;
        let assets = plan.assets;
        tracing::info!(
            host = ?self.host,
            planned_host_bytes = plan.host,
            usable_bytes = plan.usable,
            query_bytes = plan.query.bytes(),
            body_bytes = plan.body,
            body_per_client_bytes = self.limits.http.body_memory_per_client,
            query_cache_bytes = plan.query_cache,
            decode_bytes = assets.map(|a| a.decode),
            upload_bytes = assets.map(|a| a.upload),
            transform_cache_bytes = assets.map(|a| a.transform_cache),
            "memory plan"
        );
        if let PlanFit::Overcommitted {
            committed,
            smallest_host,
        } = plan.fit
        {
            tracing::warn!(
                committed_bytes = committed,
                usable_bytes = plan.usable,
                smallest_host_bytes = smallest_host,
                "the memory budgets need more than this host gives them: each holds at least one \
                 largest request of its kind (or the value set for it), so under full load the \
                 host may run out of memory before a budget refuses work with 503; give the \
                 server at least smallest_host_bytes, or lower LIBERTY_MAX_QUERY_BODY_BYTES and \
                 LIBERTY_MAX_MUTATE_BODY_BYTES (the request text floor) or the memory flags set \
                 (deploy/README.md, \"Sizing memory\")"
            );
        }
    }
}
