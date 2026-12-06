//! Primary database pool setup, occupancy snapshots ([`PoolStats`]) and
//! acquire observation ([`PoolObserver`]).
//!
//! `liberty-store` never depends on OpenTelemetry: callers (such as
//! `liberty-server`) pass a [`PoolObserver`] through
//! [`Store::with_pool_observer`](crate::Store::with_pool_observer) to record
//! `db.client.connection.wait_time` and `db.client.connection.timeouts`, and
//! poll [`Store::pool_stats`](crate::Store::pool_stats) from observable
//! callbacks.
//!
//! [`TrackedPool`] is the sole primary-pool handle on [`Store`](crate::Store)
//! and [`Catalog`](crate::Catalog). Its [`sqlx::Executor`] implementation
//! (`super::executor`) acquires a connection through [`TrackedPool::acquire`]
//! before executing the statement, so `db.client.connection.wait_time`
//! measures pool checkout time only (never SQL execution time) and every
//! primary-pool `PoolTimedOut` increments `db.client.connection.timeouts`.
//! Local transactions acquire a connection first and call `conn.begin().await`
//! so `BEGIN` RTT is excluded; only `'static` transaction entry points
//! (`begin_owned`, `begin_owned_with`) wrap `PgPool::begin` /
//! `PgPool::begin_with` because sqlx 0.9 exposes no public non-`#[doc(hidden)]`
//! constructor for `Transaction<'static, Postgres>` from an already-acquired
//! `PoolConnection`.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres, SqlSafeStr, Transaction};
use tracing::Instrument as _;

use super::catalog::{Statement, StatementEvent, StatementOutcome};
use super::statement::{Classifier, StatementSink, StatementTimer};

/// The `db.client.connection.pool.name` attribute value for the store's
/// primary connection pool.
pub const PRIMARY_POOL_NAME: &str = "primary";

/// Point-in-time snapshot of a store's primary connection pool
/// ([`Store::pool_stats`](crate::Store::pool_stats)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStats {
    /// Connections currently checked out (`size - idle`).
    pub used: u32,
    /// Connections currently open and idle in the pool.
    pub idle: u32,
    /// Configured maximum open connections (`max_connections`).
    pub max: u32,
    /// Callers currently waiting for an open connection.
    pub pending: u64,
}

/// Zero-I/O observation port for primary-pool connection acquires
/// (`db.client.connection.wait_time` and `db.client.connection.timeouts`)
/// and statements, including the commit statement on the separate write pool.
///
/// Implementations must be fast, non-blocking and infallible: the store
/// invokes them on every pool acquire completion and every statement.
pub trait PoolObserver: Send + Sync + fmt::Debug {
    /// Called after a connection is obtained from `pool`, with how long the
    /// acquire waited.
    fn on_acquire(&self, pool: &'static str, wait: Duration);

    /// Called when an acquire from `pool` times out (`sqlx::Error::PoolTimedOut`).
    fn on_timeout(&self, pool: &'static str);

    /// Called when a statement on the pool ends (`super::statement`). The
    /// default ignores it, for an observer of acquires only.
    fn on_statement(&self, _event: &StatementEvent<'_>) {}
}

/// Default no-op observer used when telemetry is disabled.
#[derive(Debug, Clone, Copy, Default)]
struct NoPoolObserver;

impl PoolObserver for NoPoolObserver {
    fn on_acquire(&self, _: &'static str, _: Duration) {}

    fn on_timeout(&self, _: &'static str) {}
}

/// Shared acquire counters, the database name and the observer attached
/// to one [`PgPool`].
#[derive(Debug)]
pub(super) struct PoolMetrics {
    name: &'static str,
    /// The database the pool connects to (`db.namespace`), when its
    /// options name one.
    namespace: Option<Arc<str>>,
    pending: AtomicU64,
    observer: Arc<dyn PoolObserver>,
}

impl PoolMetrics {
    pub(super) fn new(
        name: &'static str,
        namespace: Option<Arc<str>>,
        observer: Arc<dyn PoolObserver>,
    ) -> Self {
        Self {
            name,
            namespace,
            pending: AtomicU64::new(0),
            observer,
        }
    }

    pub(super) const fn name(&self) -> &'static str {
        self.name
    }

    pub(super) fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub(super) fn on_statement(&self, event: &StatementEvent<'_>) {
        self.observer.on_statement(event);
    }

    fn record(&self, wait: Duration, error: Option<&sqlx::Error>) {
        match error {
            None => self.observer.on_acquire(self.name, wait),
            Some(sqlx::Error::PoolTimedOut) => self.observer.on_timeout(self.name),
            Some(_) => {}
        }
    }
}

/// RAII guard for one pool acquire: increments [`PoolMetrics::pending`]
/// before awaiting the pool, records elapsed wait or timeout in
/// [`finish`](Self::finish), and decrements `pending` on drop so cancelled
/// futures and unwinds never leak a pending count.
struct AcquireGuard<'a> {
    metrics: &'a PoolMetrics,
    started: Instant,
}

impl<'a> AcquireGuard<'a> {
    fn enter(metrics: &'a PoolMetrics) -> Self {
        metrics.pending.fetch_add(1, Ordering::Relaxed);
        Self {
            metrics,
            started: Instant::now(),
        }
    }

    /// Records the outcome of the acquire and drops the pending count.
    fn finish<T>(self, result: &Result<T, sqlx::Error>) {
        self.metrics
            .record(self.started.elapsed(), result.as_ref().err());
    }
}

impl Drop for AcquireGuard<'_> {
    fn drop(&mut self) {
        self.metrics.pending.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The primary [`PgPool`] paired with its [`PoolMetrics`]. Cheap to clone
/// (`Arc`).
#[derive(Debug, Clone)]
pub(crate) struct TrackedPool {
    inner: PgPool,
    metrics: Arc<PoolMetrics>,
}

impl TrackedPool {
    /// Wraps `inner` under `name` with the no-op observer.
    pub(crate) fn new(inner: PgPool, name: &'static str) -> Self {
        let namespace = inner.connect_options().get_database().map(Arc::from);
        Self {
            inner,
            metrics: Arc::new(PoolMetrics::new(name, namespace, Arc::new(NoPoolObserver))),
        }
    }

    /// Returns a handle over the same `PgPool` reporting acquires and
    /// timeouts to `observer`.
    pub(crate) fn with_observer(&self, observer: Arc<dyn PoolObserver>) -> Self {
        Self {
            inner: self.inner.clone(),
            metrics: Arc::new(PoolMetrics::new(
                self.metrics.name,
                self.metrics.namespace.clone(),
                observer,
            )),
        }
    }

    /// Point-in-time pool occupancy and pending waiters. `O(1)`, lock-free.
    pub(crate) fn stats(&self) -> PoolStats {
        let size = self.inner.size();
        // `size()` and `num_idle()` are separate atomic loads in sqlx: clamp
        // `idle` to `size` (`u32`) so `used` never underflows and the cast
        // cannot truncate.
        #[expect(clippy::cast_possible_truncation, reason = "clamped to size (u32)")]
        let idle = self.inner.num_idle().min(size as usize) as u32;
        PoolStats {
            used: size.saturating_sub(idle),
            idle,
            max: self.inner.options().get_max_connections(),
            pending: self.metrics.pending.load(Ordering::Relaxed),
        }
    }

    /// Observes the catalog statements of a transaction on this pool.
    pub(crate) fn statements(&self) -> StatementSink {
        StatementSink(Arc::clone(&self.metrics))
    }

    /// Share the observer and namespace with a separate pool on this database.
    /// Built once per writer. No primary-pool checkout is charged for its work.
    pub(crate) fn statements_for(&self, name: &'static str) -> StatementSink {
        StatementSink(Arc::new(PoolMetrics::new(
            name,
            self.metrics.namespace.clone(),
            Arc::clone(&self.metrics.observer),
        )))
    }

    /// Times one statement the catalog does not name (the executor's).
    pub(super) fn unnamed_statement(&self) -> (StatementTimer<'_>, Classifier) {
        StatementTimer::unnamed(&self.metrics)
    }

    /// The underlying `PgPool`. Restricted to migrations, `max_connections()`,
    /// and `PgListener` (`LogWakes::open`), which require `&PgPool` directly.
    pub(crate) fn raw(&self) -> &PgPool {
        &self.inner
    }

    /// Acquires one connection from the pool, tracking pending waiters,
    /// wait duration and timeouts (excluding SQL execution and `BEGIN` RTT).
    pub(crate) async fn acquire(&self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        let guard = AcquireGuard::enter(&self.metrics);
        let result = self.inner.acquire().await;
        guard.finish(&result);
        result
    }

    /// Begins an owned `'static` transaction on a pooled connection.
    ///
    /// Note: sqlx 0.9 exposes no public non-`#[doc(hidden)]` way to build
    /// `Transaction<'static, Postgres>` from an already-acquired
    /// `PoolConnection`, so this wraps `PgPool::begin` (including the single
    /// `BEGIN` RTT in `AcquireGuard`). Prefer `acquire()` + `conn.begin()`
    /// for local transactions that do not require `'static`.
    pub(crate) async fn begin_owned(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut statement = StatementTimer::named(&self.metrics, Statement::TransactionBegin);
        let guard = AcquireGuard::enter(&self.metrics);
        let result = self
            .inner
            .begin()
            .instrument(statement.span().clone())
            .await;
        guard.finish(&result);
        statement.finish(StatementOutcome::of_sqlx(&result));
        result
    }

    /// Begins an owned `'static` transaction with custom `BEGIN` SQL.
    ///
    /// Boxed to match `sqlx::Transaction::begin` and keep callers holding
    /// multiple store futures (`Documents`) well below `clippy::large_futures`.
    /// See [`begin_owned`](Self::begin_owned) for the `BEGIN` RTT note;
    /// `statement` names the batch in the statement catalog.
    pub(crate) fn begin_owned_with<S>(
        &self,
        statement: Statement,
        sql: S,
    ) -> BoxFuture<'_, Result<Transaction<'static, Postgres>, sqlx::Error>>
    where
        S: SqlSafeStr + Send + 'static,
    {
        Box::pin(async move {
            let mut timer = StatementTimer::named(&self.metrics, statement);
            let guard = AcquireGuard::enter(&self.metrics);
            let result = self
                .inner
                .begin_with(sql)
                .instrument(timer.span().clone())
                .await;
            guard.finish(&result);
            timer.finish(StatementOutcome::of_sqlx(&result));
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    #[test]
    fn acquire_guard_decrements_on_normal_drop_and_unwind() {
        let metrics = PoolMetrics::new(PRIMARY_POOL_NAME, None, Arc::new(NoPoolObserver));
        {
            let _first = AcquireGuard::enter(&metrics);
            let _second = AcquireGuard::enter(&metrics);
            assert_eq!(metrics.pending.load(Ordering::Relaxed), 2);
        }
        assert_eq!(metrics.pending.load(Ordering::Relaxed), 0);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = AcquireGuard::enter(&metrics);
            assert_eq!(metrics.pending.load(Ordering::Relaxed), 1);
            panic!("simulated unwind");
        }));
        assert!(panicked.is_err());
        assert_eq!(metrics.pending.load(Ordering::Relaxed), 0);
    }
}
