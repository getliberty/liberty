//! The statement choke point: one DB client span and one
//! [`StatementEvent`] per SQL statement the store sends through the primary
//! pool ([`TrackedPool`](super::TrackedPool)'s executor, its `'static`
//! transactions and the read snapshot) or the commit function on the write
//! pool, named from the typed catalog
//! (`super::catalog`).
//!
//! Spans are `debug` (`liberty_store::statement` target): created only when
//! a subscriber wants them, so a server without traces pays one disabled
//! callsite check. The observer is called on every statement either way
//! ([`PoolObserver::on_statement`], a no-op unless telemetry records).

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use tracing::field::Empty;
use tracing::{Instrument as _, Span};

use super::catalog::{Statement, StatementEvent, StatementOutcome};
use super::operation::DbOperation;
use super::tracked::PoolMetrics;
use crate::error::StoreError;

/// A handle that observes statements on one database pool.
#[derive(Debug, Clone)]
pub(crate) struct StatementSink(pub(super) Arc<PoolMetrics>);

impl StatementSink {
    /// Starts timing the catalog statement `statement`.
    pub(crate) fn start(&self, statement: Statement) -> StatementTimer<'_> {
        StatementTimer::named(&self.0, statement)
    }

    /// Runs `future` as the catalog statement `statement` inside its DB
    /// client span and records the outcome (plus `rows` on success).
    pub(crate) async fn observe_with_rows<T, E>(
        &self,
        statement: Statement,
        future: impl Future<Output = Result<T, E>>,
        rows: impl FnOnce(&T) -> u64,
    ) -> Result<T, E>
    where
        Result<T, E>: StatementResult,
    {
        self.observe_counted(statement, future, |value| Some(rows(value)))
            .await
    }

    /// Runs `future` as the catalog statement `statement` inside its DB
    /// client span and records the outcome.
    pub(crate) async fn observe<T>(
        &self,
        statement: Statement,
        future: impl Future<Output = Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        self.observe_counted(statement, future, |_| None).await
    }

    /// The one observed run: the span, the outcome, and the row count when
    /// `rows` knows one.
    async fn observe_counted<T, E>(
        &self,
        statement: Statement,
        future: impl Future<Output = Result<T, E>>,
        rows: impl FnOnce(&T) -> Option<u64>,
    ) -> Result<T, E>
    where
        Result<T, E>: StatementResult,
    {
        let mut timer = self.start(statement);
        let result = future.instrument(timer.span().clone()).await;
        if let Some(count) = result.as_ref().ok().and_then(rows) {
            timer.set_rows(count);
        }
        timer.finish(result.outcome());
        result
    }
}

/// What a statement's result says about the statement: a `sqlx` error is a
/// failed statement; a store error only when it is a database error
/// ([`StatementOutcome::of_store`]).
pub(crate) trait StatementResult {
    /// The statement's outcome.
    fn outcome(&self) -> StatementOutcome;
}

impl<T> StatementResult for Result<T, sqlx::Error> {
    fn outcome(&self) -> StatementOutcome {
        StatementOutcome::of_sqlx(self)
    }
}

impl<T> StatementResult for Result<T, StoreError> {
    fn outcome(&self) -> StatementOutcome {
        StatementOutcome::of_store(self)
    }
}

/// How a [`StatementTimer`] learns its `(operation, summary)`.
#[derive(Debug)]
enum Naming {
    /// Static catalog row: zero allocations.
    Named(DbOperation, &'static str),
    /// Classified from SQL keywords just before execution (`Executor` path).
    Dynamic(Arc<AtomicU8>),
}

/// Owned `'static` handle passed into [`Classified`](super::executor) so it can
/// classify an unnamed statement when sqlx reads its SQL text.
#[derive(Debug, Clone)]
pub(super) struct Classifier {
    tag: Arc<AtomicU8>,
    span: Span,
}

impl Classifier {
    /// Classifies `sql` by keyword only and records the operation on the span.
    /// Never retains `sql`.
    pub(super) fn classify(&self, sql: &str) {
        let operation = DbOperation::classify(sql);
        if self
            .tag
            .compare_exchange(0, operation as u8, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            let summary = operation.as_str();
            self.span.record("otel.name", summary);
            self.span.record("db.operation.name", summary);
            self.span.record("db.query.summary", summary);
        }
    }
}

/// One statement in flight: its span lives until the timer drops, which
/// reports the [`StatementEvent`] (as [`StatementOutcome::Cancelled`]
/// unless [`finish`](Self::finish) said otherwise).
#[derive(Debug)]
pub(crate) struct StatementTimer<'m> {
    metrics: &'m PoolMetrics,
    span: Span,
    started: Instant,
    naming: Naming,
    rows: Option<u64>,
    outcome: Option<StatementOutcome>,
}

impl<'m> StatementTimer<'m> {
    /// A statement the catalog does not name: its operation is set when
    /// its [`Classifier`] sees its text.
    pub(super) fn unnamed(metrics: &'m PoolMetrics) -> (Self, Classifier) {
        let span = tracing::debug_span!(
            target: "liberty_store::statement",
            "statement",
            otel.name = Empty,
            otel.kind = "client",
            otel.status_code = Empty,
            db.system.name = "postgresql",
            db.namespace = metrics.namespace(),
            db.operation.name = Empty,
            db.query.summary = Empty,
            error.type = Empty,
        );
        let tag = Arc::new(AtomicU8::new(0));
        let classifier = Classifier {
            tag: Arc::clone(&tag),
            span: span.clone(),
        };
        let timer = Self {
            metrics,
            span,
            started: Instant::now(),
            naming: Naming::Dynamic(tag),
            rows: None,
            outcome: None,
        };
        (timer, classifier)
    }

    /// The catalog statement `statement`: zero heap allocations.
    pub(super) fn named(metrics: &'m PoolMetrics, statement: Statement) -> Self {
        let operation = statement.operation();
        let summary = statement.summary();
        let span = tracing::debug_span!(
            target: "liberty_store::statement",
            "statement",
            otel.name = summary,
            otel.kind = "client",
            otel.status_code = Empty,
            db.system.name = "postgresql",
            db.namespace = metrics.namespace(),
            db.operation.name = operation.as_str(),
            db.query.summary = summary,
            error.type = Empty,
        );
        Self {
            metrics,
            span,
            started: Instant::now(),
            naming: Naming::Named(operation, summary),
            rows: None,
            outcome: None,
        }
    }

    /// The DB client span of this statement.
    pub(crate) fn span(&self) -> &Span {
        &self.span
    }

    /// Records how many rows the statement returned.
    pub(crate) fn set_rows(&mut self, rows: u64) {
        self.rows = Some(rows);
    }

    /// Records how the statement ended.
    pub(crate) fn finish(&mut self, outcome: StatementOutcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for StatementTimer<'_> {
    fn drop(&mut self) {
        let (operation, summary) = match &self.naming {
            Naming::Named(operation, summary) => (*operation, *summary),
            Naming::Dynamic(tag) => {
                let raw = tag.load(Ordering::Relaxed);
                let operation = DbOperation::from_tag(raw);
                let summary = operation.as_str();
                if raw == 0 {
                    self.span.record("otel.name", summary);
                    self.span.record("db.operation.name", summary);
                    self.span.record("db.query.summary", summary);
                }
                (operation, summary)
            }
        };
        let outcome = match self.outcome {
            Some(outcome) => outcome,
            None => StatementOutcome::Cancelled,
        };
        if let Some(error_type) = outcome.error_type() {
            self.span.record("otel.status_code", "error");
            self.span.record("error.type", error_type);
        }
        self.metrics.on_statement(&StatementEvent {
            pool: self.metrics.name(),
            namespace: self.metrics.namespace(),
            operation,
            summary,
            duration: self.started.elapsed(),
            rows: self.rows,
            outcome,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::pool::{PRIMARY_POOL_NAME, PoolObserver};

    #[derive(Debug, Default)]
    struct Spy(Mutex<Vec<(DbOperation, &'static str, StatementOutcome)>>);

    impl PoolObserver for Spy {
        fn on_acquire(&self, _: &'static str, _: Duration) {}
        fn on_timeout(&self, _: &'static str) {}
        fn on_statement(&self, event: &StatementEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((event.operation, event.summary, event.outcome));
        }
    }

    #[test]
    fn unclassified_dropped_timer_records_other_and_cancelled() {
        let spy = Arc::new(Spy::default());
        let metrics = PoolMetrics::new(PRIMARY_POOL_NAME, Some(Arc::from("testdb")), spy.clone());
        {
            let (_timer, _classifier) = StatementTimer::unnamed(&metrics);
        }
        assert_eq!(
            *spy.0.lock().unwrap(),
            [(DbOperation::Other, "_OTHER", StatementOutcome::Cancelled)]
        );
    }
}
