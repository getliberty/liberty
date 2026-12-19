//! The CI gates of the benchmark: deterministic counters (statements, rows
//! and allocations per request) and the budget and expectation checks built
//! on them.
//!
//! - `counters`: the `PoolObserver` statement/row counters and allocator
//!   counters, and `count`, the cost of a workload through a target.
//! - `state`: how a workload fares over HTTP today (`HttpState`) and `gates`,
//!   the failures CI reports.

pub(crate) mod counters;
pub(crate) mod state;
