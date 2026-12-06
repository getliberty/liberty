//! Pessimistic Tier 2a advisory-locked release commit path enforcing
//! `ReleaseLimits::max_releases_per_dataset` without races on `Create`,
//! `Import`, `Unarchive`, and mixed batches (M5 Task R2, SEC-14).
//! Human review: transactions and concurrency.

use std::sync::Arc;

use liberty_core::{ReleaseLimits, TransactionId};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use sqlx::PgConnection;

use super::plan_task::{
    LoadedView, ReleasePlanTask, current_timestamp, exempt_releases, load_and_group, run_plan,
    schedule_clamped_past_wall,
};
use super::unarchive::{
    PreResolvedUnarchives, apply_pre_resolved_unarchives, pre_resolve_unarchives,
};
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::release::{
    LockExec, LockStart, ScheduledLockTargets, acquire_limit_lock, acquire_tx_locks,
    check_scheduled_lock_targets,
};
use crate::store::Store;
use crate::write::{
    Author, CommitError, CommitMode, CommitOutcome, CommitReceipt, LockedWrite, OnLockTimeout,
    Planned, PurgeScope, ReleaseBatch, TxStep, WriteGrants, Writer,
};

struct LockedLimitJob {
    writer: Arc<Writer>,
    ds: DatasetHandle,
    txn: TransactionId,
    author: Author,
    batch: Arc<ReleaseBatch>,
    array_keys: ArrayKeys,
    limits: ReleaseLimits,
    write_grants: WriteGrants,
}

/// Returns `true` when `batch` can increase the dataset's active-release count
/// and `max_releases_per_dataset` is configured, requiring the Tier 2a
/// `(LockClass::ReleaseLimit, ds)` advisory lock.
pub(super) fn needs_locked_limit(
    batch: &ReleaseBatch,
    limits: ReleaseLimits,
    mode: CommitMode,
) -> bool {
    mode == CommitMode::Commit
        && limits.max_releases_per_dataset.is_some()
        && batch.actions().iter().any(|a| {
            matches!(
                a,
                ReleaseAction::Create { .. }
                    | ReleaseAction::Import { .. }
                    | ReleaseAction::Unarchive { .. }
            )
        })
}

#[expect(
    clippy::too_many_arguments,
    reason = "locked release commit threads per-request write grants alongside snapshot inputs"
)]
pub(super) async fn commit_locked_limit(
    store: &Store,
    ds: &DatasetHandle,
    txn: &TransactionId,
    author: &Author,
    batch: &Arc<ReleaseBatch>,
    array_keys: ArrayKeys,
    limits: ReleaseLimits,
    write_grants: WriteGrants,
) -> Result<CommitOutcome, CommitError> {
    // Pre-resolve any `Unarchive` history documents outside the Tier 2a lock.
    let pre_resolved = pre_resolve_unarchives(store, ds, batch.actions(), &write_grants).await?;
    let job = LockedLimitJob {
        writer: Arc::clone(&store.writer),
        ds: ds.clone(),
        txn: txn.clone(),
        author: author.clone(),
        batch: Arc::clone(batch),
        array_keys,
        limits,
        write_grants,
    };
    let work = async move { job.execute(pre_resolved).await };
    store.writer.detached(ds.id, work).await?
}

impl LockedLimitJob {
    async fn execute(
        self,
        pre_resolved: PreResolvedUnarchives,
    ) -> Result<CommitOutcome, CommitError> {
        let on_timeout = OnLockTimeout::LookUpTxn(&self.txn);
        let body = async |tx: &mut PgConnection| self.run_in_tx(tx, pre_resolved).await;
        self.writer
            .run_locked_tx(&self.ds, on_timeout, body)
            .await?
            .into_outcome()
    }

    /// The body of the locked transaction: the Tier 2a limit lock, the
    /// plan under it, then the plan's own locks.
    async fn run_in_tx(
        &self,
        tx: &mut PgConnection,
        pre_resolved: PreResolvedUnarchives,
    ) -> Result<TxStep<CommitOutcome, CommitReceipt>, CommitError> {
        match acquire_limit_lock(tx, self.ds.id).await {
            Ok(true) => {}
            Ok(false) => return Err(StoreError::DatasetNotFound(self.ds.scope.clone()).into()),
            Err(error) => return Ok(TxStep::LockFailed(error)),
        }
        let mut planned = self.plan_in_tx(tx, pre_resolved).await?;
        planned.args.scheduled_lock_targets =
            ScheduledLockTargets::collect(&planned.plan, exempt_releases(&self.batch));
        if let Err(error) =
            acquire_tx_locks(tx, self.ds.id, LockStart::AfterLimit, &planned.args).await
        {
            return Ok(TxStep::LockFailed(error));
        }
        let targets = &planned.args.scheduled_lock_targets;
        if !targets.is_empty() {
            check_scheduled_lock_targets(LockExec::Conn(tx), self.ds.id, targets).await?;
        }
        let receipt = CommitReceipt::new(self.txn.clone(), planned.plan);
        if planned.args.writes_nothing() && planned.args.schedule_ops.is_empty() {
            return Ok(TxStep::Done(CommitOutcome::Committed(receipt)));
        }
        Ok(TxStep::Write(Box::new(LockedWrite {
            txn: self.txn.clone(),
            author: self.author.clone(),
            args: planned.args,
            receipt,
        })))
    }

    async fn plan_in_tx(
        &self,
        tx: &mut PgConnection,
        pre_resolved: PreResolvedUnarchives,
    ) -> Result<Planned, CommitError> {
        let mut loaded = load_locked_view(
            &mut *tx,
            &self.writer,
            self.ds.id,
            &self.txn,
            &self.batch,
            self.limits,
        )
        .await?;
        let restored =
            apply_pre_resolved_unarchives(tx, self.ds.id, pre_resolved, &mut loaded).await?;
        let planned = run_plan(ReleasePlanTask {
            write_limits: self.writer.options.write,
            release_limits: self.limits,
            batch: Arc::clone(&self.batch),
            txn: self.txn.clone(),
            array_keys: self.array_keys,
            loaded,
            restored_by_action: restored,
            write_grants: self.write_grants.clone(),
        })
        .await?;
        self.writer
            .authorizer
            .check(&planned.plan, &PurgeScope::None, &self.write_grants)?;
        Ok(planned)
    }
}

async fn load_locked_view(
    tx: &mut PgConnection,
    writer: &Writer,
    ds_id: i32,
    txn: &TransactionId,
    batch: &ReleaseBatch,
    limits: ReleaseLimits,
) -> Result<LoadedView, CommitError> {
    let wall_now = current_timestamp()?;
    let max_bytes = writer.options.write.max_commit_bytes;
    let loaded = load_and_group(&mut *tx, ds_id, txn, batch, limits, max_bytes, wall_now).await?;
    if schedule_clamped_past_wall(batch.actions(), wall_now, loaded.now) {
        return load_and_group(tx, ds_id, txn, batch, limits, max_bytes, loaded.now).await;
    }
    Ok(loaded)
}
