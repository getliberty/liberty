//! [`Store`] entry points for organization collaboration stores (Comments v2):
//! catalog access, GROQ [`PgSource`] snapshot opening, and atomic commits.

use liberty_core::{DatasetScope, EvaluationMemory, Perspective, ProjectId};
use sqlx::AssertSqlSafe;
use tokio::runtime::Handle;

use super::catalog::{CollaborationStores, verify_live_on};
use super::handle::CollaborationStoreHandle;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::pool::Statement;
use crate::pushdown::ScanView;
use crate::source::{Bridge, PgSource, Snapshot, begin_sql};
use crate::store::Store;
use crate::write::{CommitError, CommitOutcome, CommitRequest};

impl Store {
    /// Organization collaboration stores (`public.collaboration_stores`,
    /// migration `0080_collaboration_stores.sql`).
    pub fn collaboration(&self) -> CollaborationStores<'_> {
        CollaborationStores::new(&self.pool)
    }

    /// Opens a read-only [`PgSource`] over `handle` (negative `dataset_id`)
    /// with a caller's tenant-scoped [`ReadAccess`] and `perspective`, reusing
    /// the full pushdown planner and scan engine.
    ///
    /// Verifies inside the `REPEATABLE READ` snapshot that `handle` is still
    /// live (`deleted_at IS NULL`).
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub async fn open_collaboration_source(
        &self,
        handle: &CollaborationStoreHandle,
        project: ProjectId,
        perspective: &Perspective,
        memory: EvaluationMemory,
        access: ReadAccess,
    ) -> Result<PgSource, StoreError> {
        let bridge = Bridge::new(Handle::current());
        let mut tx = self
            .pool
            .begin_owned_with(
                Statement::SnapshotBegin,
                AssertSqlSafe(begin_sql(&self.writer.options)),
            )
            .await?;
        let observer = self.pool.statements();
        observer
            .observe(
                Statement::VerifyCollaborationStore,
                verify_live_on(&mut *tx, handle),
            )
            .await?;
        let snapshot = Snapshot::from_tx(bridge, tx, observer, &self.writer.options, memory);
        let view = ScanView::new(handle.id(), perspective, access);
        Ok(PgSource::from_snapshot(
            project,
            view,
            self.writer.options.pushdown,
            self.planner.clone(),
            snapshot,
        ))
    }

    /// Commits `req` atomically into the organization collaboration store
    /// `handle` (`liberty_write.commit_txn` with negative `dataset_id`),
    /// scheduling the sequencer and `NOTIFY` wake-ups for collaboration
    /// listeners automatically.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub async fn commit_collaboration(
        &self,
        handle: &CollaborationStoreHandle,
        scope: &DatasetScope,
        req: CommitRequest,
    ) -> Result<CommitOutcome, CommitError> {
        let ds = handle.dataset_handle(scope);
        self.writer.commit_collaboration_checked(&ds, req).await
    }
}
