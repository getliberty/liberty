//! [`ExportSnapshot`]: the one transaction every page of an export reads.
//!
//! The hosted export is "a point-in-time snapshot": no commit, tombstone or
//! purge after the request shows up in it (audit `store/export-not-snapshot`).
//! [`ExportSnapshot::open`] begins one `REPEATABLE READ READ ONLY`
//! transaction ([`read_snapshot_begin`]) and re-resolves the dataset inside
//! it (a dataset tombstoned since the request is
//! [`StoreError::DatasetNotFound`]); [`ExportSnapshot::rows`] runs one page's
//! statement in it; [`ExportSnapshot::end`] commits it after the last page.
//! Dropping it instead rolls it back as its connection returns to the pool.
//!
//! It holds one pooled connection from the first page to the last. Bounds,
//! each a typed [`ExportSnapshotEnd`] when it ends the export:
//! `statement_timeout` per page; `idle_in_transaction_session_timeout`
//! between pages, so a reader that stalls loses it
//! ([`ExportSnapshotEnd::ReaderIdle`]); and, checked before every page
//! after the first, a rate floor (its age may not pass what the bytes it
//! has read allow at the minimum rate, [`ExportSnapshotEnd::TooSlow`]) and
//! an operator's optional maximum lifetime
//! ([`ExportSnapshotEnd::MaxLifetime`]). So a snapshot holds back the
//! vacuum horizon for at most the grace plus its data at the minimum rate.
//! Read only, it takes no row locks: writers, the
//! tombstone and the purge never wait for it.

use std::time::Duration;

use liberty_core::{AclMode, MinDataRate};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, Postgres, Transaction};

use super::sql::ExportPlan;
use crate::catalog::{DatasetHandle, resolve_on};
use crate::config::StoreOptions;
use crate::documents::ReadAccess;
use crate::error::{ExportSnapshotEnd, StoreError};
use crate::pool::{Statement, TrackedPool};
use crate::source::read_snapshot_begin;
use crate::sqlstate::is_idle_in_transaction_timeout;

/// How long an export snapshot may live (`ExportRequest`'s bounds).
#[derive(Debug, Clone, Copy)]
pub(super) struct SnapshotBounds {
    /// The reader's rate floor.
    pub(super) min_rate: MinDataRate,
    /// The operator's maximum lifetime, if any.
    pub(super) max_lifetime: Option<Duration>,
}

/// An open export snapshot.
pub(super) struct ExportSnapshot {
    tx: Transaction<'static, Postgres>,
    /// Resolved once from the same snapshot as the documents it filters.
    pub(super) access: ReadAccess,
    /// Prebuilt keyset SQL statements and fixed binds for every page of this
    /// snapshot (`store/export-query-per-page`).
    plan: ExportPlan,
    /// When it began: its age is checked against `bounds`.
    opened: tokio::time::Instant,
    bounds: SnapshotBounds,
    /// The stored bytes its pages have read (the rate floor's measure).
    bytes_read: u64,
}

impl ExportSnapshot {
    /// Check the dataset identity, resolve its access, and build the export SQL
    /// plan once before the first page. The handle can predate an ACL change or
    /// dataset replacement.
    pub(super) async fn open(
        pool: &TrackedPool,
        options: &StoreOptions,
        bounds: SnapshotBounds,
        dataset: &DatasetHandle,
        types: Option<&[String]>,
        limit: i64,
        access_for: impl FnOnce(AclMode) -> ReadAccess,
    ) -> Result<Self, StoreError> {
        let opened = tokio::time::Instant::now();
        let mut tx = pool
            .begin_owned_with(
                Statement::SnapshotBegin,
                AssertSqlSafe(read_snapshot_begin(options)),
            )
            .await?;
        let live = pool
            .statements()
            .observe(
                Statement::ResolveDataset,
                resolve_on(&mut *tx, &dataset.scope),
            )
            .await?;
        if live.id != dataset.id {
            return Err(StoreError::DatasetNotFound(dataset.scope.clone()));
        }
        let access = access_for(live.acl_mode);
        let plan = ExportPlan::build(dataset.id, &access, types, limit);
        Ok(Self {
            tx,
            access,
            plan,
            opened,
            bounds,
            bytes_read: 0,
        })
    }

    /// Whether the prebuilt SQL enforces [`Self::access`] exactly.
    pub(super) const fn grant_exact(&self) -> bool {
        self.plan.grant_exact()
    }

    /// This snapshot, unless it is past its bounds; dropping it then rolls
    /// it back as its connection returns. `O(1)`.
    pub(super) fn within_bounds(self) -> Result<Self, StoreError> {
        let age = self.opened.elapsed();
        let end = if self.bounds.max_lifetime.is_some_and(|max| age >= max) {
            Some(ExportSnapshotEnd::MaxLifetime)
        } else if age > self.bounds.min_rate.deadline(self.bytes_read) {
            Some(ExportSnapshotEnd::TooSlow)
        } else {
            None
        };
        match end {
            Some(end) => Err(StoreError::ExportSnapshotEnded(end)),
            None => Ok(self),
        }
    }

    /// Counts `bytes` more read by a page. `O(1)`.
    pub(super) fn read(&mut self, bytes: u64) {
        self.bytes_read = self.bytes_read.saturating_add(bytes);
    }

    /// The rows of one page starting after `after_id`, read in the snapshot
    /// using its prebuilt SQL plan.
    pub(super) async fn rows(
        &mut self,
        pool: &TrackedPool,
        after_id: Option<&str>,
    ) -> Result<Vec<PgRow>, StoreError> {
        let rows = pool
            .statements()
            .observe_with_rows(
                Statement::ExportPage,
                self.plan.page_query(after_id).fetch_all(&mut *self.tx),
                |rows| rows.len() as u64,
            )
            .await
            .map_err(|error| {
                if is_idle_in_transaction_timeout(&error) {
                    StoreError::ExportSnapshotEnded(ExportSnapshotEnd::ReaderIdle)
                } else {
                    StoreError::from(error)
                }
            })?;
        Ok(rows)
    }

    /// Ends the snapshot after the last page (`COMMIT` of a read-only
    /// transaction) and returns its connection to the pool.
    pub(super) async fn end(self, pool: &TrackedPool) -> Result<(), StoreError> {
        pool.statements()
            .observe_with_rows(Statement::ExportEnd, self.tx.commit(), |()| 0)
            .await?;
        Ok(())
    }
}
