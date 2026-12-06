//! One `REPEATABLE READ READ ONLY` transaction per evaluation, opened
//! before the evaluation starts (task R2, HARDEN-1).
//!
//! Every scan and `get` of one evaluation reads the same snapshot on one
//! pooled connection (bounded by the pool acquire timeout, `statement_timeout`,
//! `idle_in_transaction_session_timeout`, `ScanLimits::max_rows`, and
//! `EvaluationMemory::scan`). A savepoint lets a failed pushed statement roll
//! back and re-run unpushed in the same snapshot.

use std::cell::{Cell, RefCell};

use liberty_core::{DatasetScope, EvaluationMemory, ProjectId};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgConnection, Postgres, Row as _, Transaction};

use super::bridge::Bridge;
use crate::access::{SystemGroupRow, list_for_project_on};
use crate::catalog::{DatasetHandle, resolve_on};
use crate::config::StoreOptions;
use crate::error::{ScanLimitKind, StoreError};
use crate::perspective::ScanRoom;
use crate::pool::{Statement, StatementOutcome, StatementSink, TrackedPool};
use crate::pushdown::{Binds, PlanMode, SqlPlan};
use crate::write::{CommitBytes, Read, ReadSet, read};

/// A stored row `(id, body text)`, read in place so bodies are never copied
/// before parsing (audit `store/row-decoded-twice`).
#[derive(Debug)]
pub(crate) struct Row(PgRow);

impl Row {
    pub(crate) fn text(&self) -> Result<(&str, &str), StoreError> {
        Ok((self.0.try_get(0)?, self.0.try_get(1)?))
    }

    fn text_len(&self) -> Result<u64, StoreError> {
        let id: &[u8] = self.0.try_get_unchecked(0)?;
        let body: &[u8] = self.0.try_get_unchecked(1)?;
        Ok((id.len() + body.len()) as u64)
    }
}

const SAVEPOINT: &str = "liberty_pushdown";

/// The transaction of one evaluation, the statements it sent and the rows
/// it read.
#[derive(Debug)]
pub(crate) struct Snapshot {
    bridge: Bridge,
    /// `Some` until `Drop` takes it; borrowed only inside [`Snapshot::run`].
    transaction: RefCell<Option<Transaction<'static, Postgres>>>,
    observer: StatementSink,
    statements: Cell<u64>,
    cursors: Cell<u32>,
    max_rows: u64,
    max_bytes: u64,
    rows_read: Cell<u64>,
    bytes_read: Cell<u64>,
}

impl Snapshot {
    /// Opens the snapshot of `scope` on one connection of `pool` (`memory.scan`
    /// byte cap), resolving the dataset inside the snapshot.
    pub(crate) async fn open(
        pool: &TrackedPool,
        options: &StoreOptions,
        memory: EvaluationMemory,
        scope: &DatasetScope,
        bridge: Bridge,
    ) -> Result<(Self, DatasetHandle), StoreError> {
        let mut tx = pool
            .begin_owned_with(Statement::SnapshotBegin, AssertSqlSafe(begin_sql(options)))
            .await?;
        let observer = pool.statements();
        let dataset = observer
            .observe_with_rows(
                Statement::ResolveDataset,
                resolve_on(&mut *tx, scope),
                |_| 1,
            )
            .await?;
        Ok((
            Self::from_tx(bridge, tx, observer, options, memory),
            dataset,
        ))
    }

    pub(crate) fn from_tx(
        bridge: Bridge,
        tx: Transaction<'static, Postgres>,
        observer: StatementSink,
        options: &StoreOptions,
        memory: EvaluationMemory,
    ) -> Self {
        Self {
            bridge,
            transaction: RefCell::new(Some(tx)),
            observer,
            statements: Cell::new(2),
            cursors: Cell::new(0),
            max_rows: options.scan.max_rows,
            max_bytes: memory.scan,
            rows_read: Cell::new(0),
            bytes_read: Cell::new(0),
        }
    }

    /// The rows of `plan`'s statement (one round trip).
    pub(crate) fn rows(&self, plan: &SqlPlan) -> Result<Vec<Row>, StoreError> {
        self.rows_of(Statement::ScanRows, plan.sql(), plan.binds())
    }

    /// The rows of `sql` with `binds`, the catalog's `statement` (one round
    /// trip; a statement that returns no rows gives an empty list), counted
    /// against the scan limits.
    pub(crate) fn rows_of(
        &self,
        statement: Statement,
        sql: &str,
        binds: &Binds,
    ) -> Result<Vec<Row>, StoreError> {
        let rows = self.run(
            statement,
            async |conn| {
                binds
                    .apply(sqlx::query(AssertSqlSafe(sql)))
                    .fetch_all(conn)
                    .await
            },
            |rows| rows.len() as u64,
        )?;
        let rows: Vec<Row> = rows.into_iter().map(Row).collect();
        self.count(&rows)?;
        Ok(rows)
    }

    pub(crate) fn explain(
        &self,
        plan: &SqlPlan,
        mode: PlanMode,
    ) -> Result<Vec<String>, StoreError> {
        self.run(
            Statement::ScanExplain,
            async |conn| {
                let rows = match mode {
                    PlanMode::Custom => {
                        let sql = format!("EXPLAIN {}", plan.sql());
                        plan.binds()
                            .apply(sqlx::query(AssertSqlSafe(sql)))
                            .fetch_all(conn)
                            .await?
                    }
                    PlanMode::Generic => {
                        let sql = format!("EXPLAIN (GENERIC_PLAN) {}", plan.sql());
                        sqlx::raw_sql(AssertSqlSafe(sql)).fetch_all(conn).await?
                    }
                };
                rows.iter().map(|r| r.try_get::<String, _>(0)).collect()
            },
            |_| 0,
        )
    }

    pub(crate) fn restore(&self) -> Result<(), StoreError> {
        let sql = format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}");
        let op = async |conn: &mut PgConnection| {
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(conn)
                .await
                .map(drop)
        };
        self.run(Statement::SavepointRestore, op, |()| 0)
    }

    pub(crate) fn cursor_name(&self) -> String {
        let n = self.cursors.get();
        self.cursors.set(n + 1);
        format!("liberty_scan_{n}")
    }

    pub(crate) fn statements(&self) -> u64 {
        self.statements.get()
    }

    fn count(&self, rows: &[Row]) -> Result<(), StoreError> {
        let read = self.rows_read.get() + rows.len() as u64;
        self.rows_read.set(read);
        if read > self.max_rows {
            return Err(StoreError::ScanTooLarge {
                kind: ScanLimitKind::Rows,
                limit: self.max_rows,
            });
        }
        let mut text = 0_u64;
        for row in rows {
            text = text.saturating_add(row.text_len()?);
        }
        self.read_bytes(text)
    }

    pub(crate) fn room(&self) -> ScanRoom {
        ScanRoom {
            left: self.max_bytes.saturating_sub(self.bytes_read.get()),
            limit: self.max_bytes,
        }
    }

    pub(crate) fn count_parsed(&self, bytes: u64) -> Result<(), StoreError> {
        self.read_bytes(bytes)
    }

    fn read_bytes(&self, count: u64) -> Result<(), StoreError> {
        let bytes = self.bytes_read.get().saturating_add(count);
        self.bytes_read.set(bytes);
        if bytes > self.max_bytes {
            return Err(StoreError::ScanTooLarge {
                kind: ScanLimitKind::Bytes,
                limit: self.max_bytes,
            });
        }
        Ok(())
    }

    pub(crate) fn stored(
        &self,
        ds: i32,
        ids: &[String],
        budget: &mut CommitBytes,
    ) -> Result<Read, StoreError> {
        let read = self.run(
            Statement::StoredRows,
            async |conn| read(conn, ds, None, ReadSet::ids(ids), budget).await,
            |r| r.rows.len() as u64,
        )?;
        for row in &read.rows {
            self.read_bytes(row.len() as u64)?;
        }
        Ok(read)
    }

    pub(crate) fn system_groups(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<SystemGroupRow>, StoreError> {
        self.run(
            Statement::SystemGroups,
            async |conn| list_for_project_on(conn, project).await,
            |r| r.len() as u64,
        )
    }

    fn run<R, E: Into<StoreError>>(
        &self,
        statement: Statement,
        run: impl AsyncFnOnce(&mut PgConnection) -> Result<R, E>,
        rows: impl FnOnce(&R) -> u64,
    ) -> Result<R, StoreError> {
        let mut slot = self.transaction.borrow_mut();
        let transaction = slot.as_mut().ok_or(StoreError::SnapshotClosed)?;
        self.statements.set(self.statements.get() + 1);
        let mut timer = self.observer.start(statement);
        let entered = timer.span().enter();
        let result = self
            .bridge
            .block_on(run(&mut **transaction))
            .map_err(Into::into);
        drop(entered);
        if let Ok(value) = &result {
            timer.set_rows(rows(value));
        }
        timer.finish(StatementOutcome::of_store(&result));
        result
    }
}

/// An evaluation snapshot's opening batch: [`read_snapshot_begin`] plus the
/// pushdown savepoint.
pub(crate) fn begin_sql(options: &StoreOptions) -> String {
    format!("{}; SAVEPOINT {SAVEPOINT}", read_snapshot_begin(options))
}

/// The opening batch of every read snapshot (an evaluation's, an export's):
/// `REPEATABLE READ READ ONLY` with its statement and idle bounds (integers
/// from typed options). Read only, it takes no row locks, so writers never
/// wait for it; PostgreSQL ends one left idle past the idle bound.
pub(crate) fn read_snapshot_begin(options: &StoreOptions) -> String {
    format!(
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; \
         SET LOCAL statement_timeout = {}; \
         SET LOCAL idle_in_transaction_session_timeout = {}",
        options.statement_timeout.as_millis(),
        options.idle_in_transaction_timeout.as_millis(),
    )
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.bridge.drop_within(self.transaction.get_mut().take());
    }
}
