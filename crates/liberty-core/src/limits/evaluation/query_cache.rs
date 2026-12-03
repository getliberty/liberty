//! [`QueryCacheLimits`]: how much memory the compiled GROQ queries a server
//! keeps for reuse may hold.

/// Bounds of the process-wide cache of compiled GROQ queries
/// (`liberty_groq::QueryCache`). Studio and sites send a small set of
/// query texts with varying parameters, and parameters are bound at
/// evaluation, so one compiled query serves every request with its text,
/// dialect and limits. Each entry is weighed by an estimate of its heap
/// bytes (its text, its lowered nodes and the constants folding built).
/// Neither bound changes a result: a query the cache does not keep is
/// compiled for its request, as without a cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryCacheLimits {
    /// Bytes all kept queries may hold together; `0` keeps none.
    pub bytes: u64,
    /// The heaviest single query kept: a larger text is not even looked
    /// up, and a heavier compiled query is used for its request only, so
    /// a few huge (or hostile) texts cannot evict the hot set.
    pub max_entry_bytes: u64,
}

impl QueryCacheLimits {
    /// The defaults (`Limits::DEFAULT.query_cache`) reflect measured cache entry sizes.
    pub const DEFAULT: Self = Self {
        bytes: 32 << 20,
        max_entry_bytes: 1 << 20,
    };
}
