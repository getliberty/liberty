//! [`sqlx::Executor`] implementation for [`TrackedPool`].
//!
//! Every statement acquires a connection through [`TrackedPool::acquire`]
//! before running on the checked-out connection, so pool wait time and
//! timeout telemetry measure checkout only (never SQL execution time).
//! Each call is one observed statement (`super::statement`): a DB client
//! span and a `StatementEvent` named by keyword from its text
//! ([`Classified`]), timed from after the checkout to its last row.
//! [`Executor::fetch_many`] streams row-by-row in `O(1)` memory via a safe
//! single-slot yielder ([`DrivenStream`]) so early drops return the pooled
//! connection immediately without buffering the result set.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::{BoxStream, Stream};
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArguments, PgQueryResult, PgRow, PgStatement, PgTypeInfo};
use sqlx::{Either, Execute, Executor, PgConnection, Postgres, SqlStr, Statement as _};

use tracing::Instrument as _;

use super::TrackedPool;
use super::catalog::StatementOutcome;
use super::statement::Classifier;

/// Acquires `slot`'s guard, recovering the inner value if a prior panic
/// poisoned the mutex.
fn lock_slot<T>(slot: &Mutex<Option<T>>) -> MutexGuard<'_, Option<T>> {
    match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One-item pull-based yielder paired with [`DrivenStream`]: holds at most
/// one yielded item in memory (`O(1)`) and runs on the caller's task with
/// zero `unsafe` and zero background tasks.
struct Yielder<T> {
    slot: Arc<Mutex<Option<T>>>,
}

impl<T> Yielder<T> {
    fn send(&self, item: T) -> YieldOnce<'_, T> {
        YieldOnce {
            slot: &self.slot,
            item: Some(item),
        }
    }
}

struct YieldOnce<'a, T> {
    slot: &'a Mutex<Option<T>>,
    item: Option<T>,
}

impl<T: Unpin> Future for YieldOnce<'_, T> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        match self.item.take() {
            Some(item) => {
                *lock_slot(self.slot) = Some(item);
                Poll::Pending
            }
            None => Poll::Ready(()),
        }
    }
}

/// Safe `Stream` driven by a boxed `Future` that deposits one item at a time
/// into `slot`. Dropping the stream drops `driver` synchronously, releasing
/// any borrowed `PoolConnection` or `AcquireGuard` immediately.
struct DrivenStream<'e, T> {
    driver: BoxFuture<'e, ()>,
    slot: Arc<Mutex<Option<T>>>,
    done: bool,
}

impl<'e, T: Send + 'e> DrivenStream<'e, T> {
    fn boxed<F, Fut>(build: F) -> BoxStream<'e, T>
    where
        F: FnOnce(Yielder<T>) -> Fut,
        Fut: Future<Output = ()> + Send + 'e,
    {
        let slot = Arc::new(Mutex::new(None));
        let yielder = Yielder {
            slot: Arc::clone(&slot),
        };
        Box::pin(Self {
            driver: Box::pin(build(yielder)),
            slot,
            done: false,
        })
    }
}

impl<T> Stream for DrivenStream<'_, T> {
    type Item = T;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        let status = self.driver.as_mut().poll(cx);
        let item = lock_slot(&self.slot).take();
        if let Some(item) = item {
            if status.is_ready() {
                self.done = true;
            }
            return Poll::Ready(Some(item));
        }
        match status {
            Poll::Ready(()) => {
                self.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// `query`, naming the statement from its text when sqlx reads it
/// (once, just before sending it); everything else passes through.
struct Classified<E> {
    query: E,
    classifier: Classifier,
}

impl<'q, E: Execute<'q, Postgres>> Execute<'q, Postgres> for Classified<E> {
    fn sql(self) -> SqlStr {
        let sql = self.query.sql();
        self.classifier.classify(sql.as_str());
        sql
    }

    fn statement(&self) -> Option<&PgStatement> {
        let statement = self.query.statement();
        if let Some(stmt) = statement {
            self.classifier.classify(stmt.sql().as_str());
        }
        statement
    }

    fn take_arguments(&mut self) -> Result<Option<PgArguments>, BoxDynError> {
        self.query.take_arguments()
    }

    fn persistent(&self) -> bool {
        self.query.persistent()
    }
}

impl TrackedPool {
    /// Runs one statement on a checked-out connection, observed as an
    /// unnamed statement from after the checkout to its end.
    async fn observed<T>(
        &self,
        run: impl AsyncFnOnce(&mut PgConnection, Classifier) -> Result<T, sqlx::Error>,
        rows: impl FnOnce(&T) -> Option<u64>,
    ) -> Result<T, sqlx::Error> {
        let mut conn = self.acquire().await?;
        let (mut timer, classifier) = self.unnamed_statement();
        let span = timer.span().clone();
        let result = run(&mut conn, classifier).instrument(span).await;
        if let Ok(value) = &result
            && let Some(count) = rows(value)
        {
            timer.set_rows(count);
        }
        timer.finish(StatementOutcome::of_sqlx(&result));
        result
    }
}

/// Forwards a single-result `Executor` method through `TrackedPool::observed`.
macro_rules! delegate_observed {
    ($method:ident -> $ret:ty, $rows:expr) => {
        fn $method<'e, 'q: 'e, E>(self, query: E) -> BoxFuture<'e, Result<$ret, sqlx::Error>>
        where
            'p: 'e,
            E: 'q + Execute<'q, Self::Database>,
        {
            let pool = self.clone();
            Box::pin(async move {
                pool.observed(
                    async move |conn, classifier| {
                        conn.$method(Classified { query, classifier }).await
                    },
                    $rows,
                )
                .await
            })
        }
    };
}

impl<'p> Executor<'p> for &'_ TrackedPool {
    type Database = Postgres;

    delegate_observed!(execute -> PgQueryResult, |_| None);
    delegate_observed!(fetch_all -> Vec<PgRow>, |rows| Some(rows.len() as u64));
    delegate_observed!(fetch_one -> PgRow, |_| Some(1));
    delegate_observed!(fetch_optional -> Option<PgRow>, |row| Some(u64::from(row.is_some())));

    fn fetch_many<'e, 'q: 'e, E>(
        self,
        query: E,
    ) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, sqlx::Error>>
    where
        'p: 'e,
        E: 'q + Execute<'q, Self::Database>,
    {
        let pool = self.clone();
        DrivenStream::boxed(move |yielder| async move {
            match pool.acquire().await {
                Err(err) => yielder.send(Err(err)).await,
                Ok(mut conn) => {
                    let (mut timer, classifier) = pool.unnamed_statement();
                    let span = timer.span().clone();
                    let (outcome, returned) = async {
                        let mut outcome = StatementOutcome::Succeeded;
                        let mut returned = 0_u64;
                        let mut rows = (&mut *conn).fetch_many(Classified { query, classifier });
                        while let Some(item) = rows.next().await {
                            if item.is_err() {
                                outcome = StatementOutcome::Failed;
                            } else if matches!(item, Ok(Either::Right(_))) {
                                returned += 1;
                            }
                            yielder.send(item).await;
                        }
                        (outcome, returned)
                    }
                    .instrument(span)
                    .await;
                    timer.set_rows(returned);
                    timer.finish(outcome);
                }
            }
        })
    }

    fn prepare_with<'e>(
        self,
        sql: SqlStr,
        parameters: &'e [PgTypeInfo],
    ) -> BoxFuture<'e, Result<PgStatement, sqlx::Error>>
    where
        'p: 'e,
    {
        let pool = self.clone();
        Box::pin(async move {
            pool.observed(
                async move |conn, classifier| {
                    classifier.classify(sql.as_str());
                    conn.prepare_with(sql, parameters).await
                },
                |_| None,
            )
            .await
        })
    }

    fn describe<'e>(
        self,
        sql: SqlStr,
    ) -> BoxFuture<'e, Result<sqlx::Describe<Self::Database>, sqlx::Error>>
    where
        'p: 'e,
    {
        let pool = self.clone();
        Box::pin(async move {
            pool.observed(
                async move |conn, classifier| {
                    classifier.classify(sql.as_str());
                    conn.describe(sql).await
                },
                |_| None,
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use sqlx::Row as _;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;
    use crate::pool::{DbOperation, PRIMARY_POOL_NAME, PoolObserver, StatementEvent};

    #[derive(Debug, Default)]
    struct CountingObserver {
        acquires: AtomicU64,
        timeouts: AtomicU64,
        statements: Mutex<Vec<(DbOperation, &'static str, StatementOutcome)>>,
    }

    impl PoolObserver for CountingObserver {
        fn on_acquire(&self, _: &'static str, _: Duration) {
            self.acquires.fetch_add(1, Ordering::Relaxed);
        }

        fn on_timeout(&self, _: &'static str) {
            self.timeouts.fetch_add(1, Ordering::Relaxed);
        }

        fn on_statement(&self, event: &StatementEvent<'_>) {
            self.statements
                .lock()
                .unwrap()
                .push((event.operation, event.summary, event.outcome));
        }
    }

    #[sqlx::test]
    async fn fetch_many_streams_and_returns_connection_on_early_drop(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let raw = pool
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(2))
            .connect_lazy_with(connect);
        let observer = Arc::new(CountingObserver::default());
        let tracked = TrackedPool::new(raw, PRIMARY_POOL_NAME).with_observer(observer.clone());

        {
            let mut stream = (&tracked).fetch_many("SELECT generate_series(1, 5) AS n");
            let first = stream
                .next()
                .await
                .expect("stream must yield row 1")
                .expect("row 1 must succeed");
            let row = first.right().expect("expected row, not query result");
            let n: i32 = row.try_get("n").unwrap();
            assert_eq!(n, 1);
            // Connection stays checked out while the stream is still open (proves streaming, not buffering).
            assert_eq!(tracked.stats().used, 1);
            assert_eq!(tracked.stats().pending, 0);
            assert_eq!(observer.acquires.load(Ordering::Relaxed), 1);
            // Drop `stream` early before reading rows 2..=5.
        }

        // The single connection is returned cleanly and reusable immediately.
        let check: i32 = sqlx::query_scalar("SELECT 42")
            .fetch_one(&tracked)
            .await
            .unwrap();
        assert_eq!(check, 42);

        // Prepared statements executed via `&TrackedPool` classify by SQL verb (never `_OTHER`).
        let prepared = (&tracked)
            .prepare(sqlx::SqlSafeStr::into_sql_str("SELECT 7"))
            .await
            .unwrap();
        let seven: i32 = prepared.query_scalar().fetch_one(&tracked).await.unwrap();
        assert_eq!(seven, 7);

        // `PoolConnection::drop` returns to sqlx's idle queue asynchronously.
        tokio::time::timeout(Duration::from_secs(2), async {
            while tracked.stats().used != 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("connection must return to idle after query completes");
        assert_eq!(tracked.stats().pending, 0);
        assert_eq!(observer.acquires.load(Ordering::Relaxed), 4);
        assert_eq!(observer.timeouts.load(Ordering::Relaxed), 0);

        let statements = observer.statements.lock().unwrap().clone();
        assert_eq!(
            statements,
            [
                (DbOperation::Select, "SELECT", StatementOutcome::Cancelled),
                (DbOperation::Select, "SELECT", StatementOutcome::Succeeded),
                (DbOperation::Select, "SELECT", StatementOutcome::Succeeded),
                (DbOperation::Select, "SELECT", StatementOutcome::Succeeded),
            ]
        );
        assert_eq!(StatementOutcome::Cancelled.error_type(), Some("cancelled"));
    }
}
