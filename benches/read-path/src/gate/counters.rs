//! Deterministic counters: SQL statements and rows per request (via the
//! store's [`PoolObserver`] statement choke point, plan Q8) and heap
//! allocations per request (`stats_alloc`, installed as the global allocator
//! in `main.rs`).
//!
//! Timings depend on the machine; these do not, so CI can gate on them.
//! Statements are counted only while [`Counters::start`] has not been
//! dropped, so timed runs pay one relaxed load per statement.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Result, bail};
use liberty_store::{DbOperation, PoolObserver, StatementEvent};
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};
use storage_spike::generate::Layout;

use crate::measure::Target;
use crate::workloads::{Workload, draw};

/// The instrumented system allocator (`main.rs` installs it).
pub(crate) type Allocator = StatsAlloc<std::alloc::System>;

/// The global allocator's counters.
pub(crate) fn allocator() -> &'static Allocator {
    &INSTRUMENTED_SYSTEM
}

#[derive(Debug, Default)]
struct Tally {
    active: AtomicBool,
    statements: AtomicU64,
    rows: AtomicU64,
}

static TALLY: OnceLock<Arc<Tally>> = OnceLock::new();

fn tally() -> Arc<Tally> {
    Arc::clone(TALLY.get_or_init(|| Arc::new(Tally::default())))
}

/// The `PoolObserver` attached to each benchmark `Store`: counts non-`BEGIN`
/// SQL statements and returned rows while `active` (matching the workload
/// budgets in `workloads/catalog.rs`, where `BEGIN` is batched with the
/// snapshot opening).
#[derive(Debug)]
struct StatementCounter(Arc<Tally>);

impl PoolObserver for StatementCounter {
    fn on_acquire(&self, _: &'static str, _: Duration) {}

    fn on_timeout(&self, _: &'static str) {}

    fn on_statement(&self, event: &StatementEvent<'_>) {
        if !self.0.active.load(Ordering::Relaxed) {
            return;
        }
        if event.operation != DbOperation::Begin {
            self.0.statements.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(rows) = event.rows {
            self.0.rows.fetch_add(rows, Ordering::Relaxed);
        }
    }
}

/// Returns the shared [`PoolObserver`] that feeds [`Counters`].
pub(crate) fn observer() -> Arc<dyn PoolObserver> {
    Arc::new(StatementCounter(tally()))
}

/// What a stretch of work cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cost {
    /// SQL statements the store sent.
    pub(crate) statements: u64,
    /// Rows those statements returned.
    pub(crate) rows: u64,
    /// Heap allocations in the whole process (client and server).
    pub(crate) allocations: u64,
    /// Bytes allocated in the whole process.
    pub(crate) bytes: u64,
}

/// Counts from [`Counters::start`] until [`Counters::finish`].
#[derive(Debug)]
pub(crate) struct Counters {
    tally: Arc<Tally>,
    statements: u64,
    rows: u64,
    allocations: usize,
    bytes: usize,
}

impl Counters {
    /// Starts counting.
    pub(crate) fn start() -> Self {
        let tally = tally();
        tally.active.store(true, Ordering::Relaxed);
        let alloc = allocator().stats();
        Self {
            statements: tally.statements.load(Ordering::Relaxed),
            rows: tally.rows.load(Ordering::Relaxed),
            allocations: alloc.allocations,
            bytes: alloc.bytes_allocated,
            tally,
        }
    }

    /// Stops counting and returns the cost since `start`.
    pub(crate) fn finish(self) -> Cost {
        let alloc = allocator().stats();
        self.tally.active.store(false, Ordering::Relaxed);
        Cost {
            statements: self.tally.statements.load(Ordering::Relaxed) - self.statements,
            rows: self.tally.rows.load(Ordering::Relaxed) - self.rows,
            allocations: (alloc.allocations - self.allocations) as u64,
            bytes: (alloc.bytes_allocated - self.bytes) as u64,
        }
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        self.tally.active.store(false, Ordering::Relaxed);
    }
}

/// Requests per workload in the counted pass (after one unmeasured).
const COUNTED_REQUESTS: usize = 5;

/// What the store costs for `workload` through `target`: the largest of
/// each counter over a few sequential requests (the first, which fills
/// caches, is not counted).
pub(crate) async fn count(target: &Target, workload: &Workload, data: &Layout) -> Result<Cost> {
    let requests = draw(workload, data, 0xC0_0001, COUNTED_REQUESTS + 1)?;
    let (warm, counted) = requests.split_at(1);
    for request in warm {
        target.run(request).await?;
    }
    let mut worst = Cost::default();
    for request in counted {
        let counters = Counters::start();
        let result = target.run(request).await;
        let cost = counters.finish();
        result?;
        if cost.statements == 0 {
            bail!(
                "the statement counters read zero for a request that reads documents: the PoolObserver statements did not arrive"
            );
        }
        worst = Cost {
            statements: worst.statements.max(cost.statements),
            rows: worst.rows.max(cost.rows),
            allocations: worst.allocations.max(cost.allocations),
            bytes: worst.bytes.max(cost.bytes),
        };
    }
    Ok(worst)
}
