//! Pessimistic locked commits (`commit_locked`) and guarded transactional
//! writes (`write_guarded`: Tier 2b/3 advisory locks + in-transaction
//! scheduled-release lock re-checks + atomic `apply_schedule_ops`; M2-W9 &
//! M5-R2): the bodies of their locked transactions (`locked_tx`). Human
//! review: transactions and concurrency.

use std::convert::Infallible;
use std::sync::Arc;

use liberty_core::TransactionId;
use sqlx::PgConnection;

use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::locks;
use crate::mirror::{ScopeMirrorGuard, ensure_not_mirrored_scope_in_tx};
use crate::release::{
    LockExec, LockStart, ScheduleOp, acquire_schedule_lock, acquire_tx_locks,
    check_scheduled_lock_targets, release_lock_ids,
};
use crate::write::commit::attempt::Attempt;
use crate::write::commit::locked_tx::{LockedWrite, OnLockTimeout, TxEnd, TxStep};
use crate::write::commit::writer::{Next, Writer};
use crate::write::plan::CommitArgs;
use crate::write::{Author, CommitBody, CommitError, CommitMode, CommitOutcome, CommitRequest};

impl Writer {
    /// Commits a collaboration store request inside a locked transaction that
    /// atomically verifies the target dataset scope is not an active mirror
    /// replica (`ensure_not_mirrored_scope_in_tx`) before committing.
    pub(crate) async fn commit_collaboration_checked(
        self: &Arc<Self>,
        ds: &DatasetHandle,
        req: CommitRequest,
    ) -> Result<CommitOutcome, CommitError> {
        if self.sequencer.is_halted(ds.id) {
            return Err(CommitError::SequencingHalted);
        }
        let (attempt, author, mode) = Attempt::of(req)?;
        let this = Arc::clone(self);
        let task_ds = ds.clone();
        let work = async move {
            this.run_collaboration_checked(&task_ds, &attempt, &author, mode)
                .await
        };
        self.detached(ds.id, work).await?
    }

    async fn run_collaboration_checked(
        &self,
        ds: &DatasetHandle,
        attempt: &Attempt,
        author: &Author,
        mode: CommitMode,
    ) -> Result<CommitOutcome, CommitError> {
        let retries = self.options.write.commit_retries;
        let mut pause = self.options.write.commit_retry_pause.retry();
        let on_timeout = OnLockTimeout::LookUpTxn(&attempt.txn);
        for attempt_no in 0..=retries {
            if attempt_no > 0 {
                tokio::time::sleep(pause.next_delay()).await;
            }
            let body = async |tx: &mut PgConnection| {
                match ensure_not_mirrored_scope_in_tx(tx, &ds.scope).await? {
                    ScopeMirrorGuard::Allowed => {}
                    ScopeMirrorGuard::Mirrored => {
                        return Err(StoreError::ReadOnlyMirrorReplica(ds.scope.clone()).into());
                    }
                    ScopeMirrorGuard::LockFailed(error) => return Ok(TxStep::LockFailed(error)),
                }
                self.plan_locked(tx, ds, attempt, author, mode).await
            };
            match self.run_locked_tx(ds, on_timeout, body).await? {
                TxEnd::Done(outcome) => return Ok(outcome),
                TxEnd::Committed(receipt) => return Ok(CommitOutcome::Committed(receipt)),
                TxEnd::Replan => {}
            }
        }
        Err(CommitError::Conflict)
    }
    /// Commits `attempt` with its families locked before the read, on its
    /// own task. Never re-plans: a failure that would is a conflict.
    pub(super) async fn commit_locked(
        self: &Arc<Self>,
        ds: &DatasetHandle,
        attempt: &Attempt,
        author: &Author,
        extra_schedule_ops: Vec<ScheduleOp>,
    ) -> Result<CommitOutcome, CommitError> {
        let this = Arc::clone(self);
        let (task_ds, attempt, author) = (ds.clone(), attempt.clone(), author.clone());
        let work = async move {
            this.locked(&task_ds, &attempt, &author, extra_schedule_ops)
                .await
        };
        self.detached(ds.id, work).await?
    }

    async fn locked(
        &self,
        ds: &DatasetHandle,
        attempt: &Attempt,
        author: &Author,
        extra_schedule_ops: Vec<ScheduleOp>,
    ) -> Result<CommitOutcome, CommitError> {
        let on_timeout = OnLockTimeout::LookUpTxn(&attempt.txn);
        let body = async move |tx: &mut PgConnection| {
            let locks = take_attempt_locks(tx, ds.id, attempt, &extra_schedule_ops).await;
            if let Err(error) = locks {
                return Ok(TxStep::LockFailed(error));
            }
            let mut step = self
                .plan_locked(tx, ds, attempt, author, CommitMode::Commit)
                .await?;
            if let TxStep::Write(write) = &mut step {
                write.args.schedule_ops.extend(extra_schedule_ops);
            }
            Ok(step)
        };
        self.run_locked_tx(ds, on_timeout, body)
            .await?
            .into_outcome()
    }

    /// Transactional write path when `args` carries `schedule_ops` or
    /// `scheduled_lock_targets`: acquires Tier 1 → Tier 2b → Tier 3 locks in
    /// global order, re-checks scheduled locks inside the transaction (closing
    /// the prepare-to-commit TOCTOU window), runs `commit_txn` and
    /// `apply_schedule_ops`, and commits atomically.
    pub(super) async fn write_guarded(
        &self,
        ds: &DatasetHandle,
        txn: TransactionId,
        author: Author,
        args: CommitArgs,
    ) -> Result<Next, CommitError> {
        let on_timeout = OnLockTimeout::LookUpTxn(&txn);
        let write = LockedWrite {
            txn: txn.clone(),
            author,
            args,
            receipt: (),
        };
        let body = async move |tx: &mut PgConnection| {
            let args = &write.args;
            if let Err(error) = acquire_tx_locks(tx, ds.id, LockStart::Dataset, args).await {
                return Ok(TxStep::LockFailed(error));
            }
            let targets = &args.scheduled_lock_targets;
            if !targets.is_empty() {
                check_scheduled_lock_targets(LockExec::Conn(tx), ds.id, targets).await?;
            }
            Ok(TxStep::<Infallible, ()>::Write(Box::new(write)))
        };
        Ok(match self.run_locked_tx(ds, on_timeout, body).await? {
            TxEnd::Committed(()) => Next::Committed,
            TxEnd::Replan => Next::Replan,
            TxEnd::Done(never) => match never {},
        })
    }
}

/// Acquires locks for a pessimistic `attempt` in strict Tier 1 → Tier 2b →
/// Tier 3 order: takes Tier 2b shared when the attempt may delete published
/// documents (or exclusive if `extra_schedule_ops` upserts) and includes
/// `_.releases.<r>` shared for any version ids named in `attempt`.
async fn take_attempt_locks(
    tx: &mut PgConnection,
    ds: i32,
    attempt: &Attempt,
    extra_schedule_ops: &[ScheduleOp],
) -> Result<(), sqlx::Error> {
    let exclusive_schedule = extra_schedule_ops.iter().any(ScheduleOp::is_upsert);
    let may_delete_pub = matches!(
        *attempt.body,
        CommitBody::Actions(_) | CommitBody::Variant(_)
    );
    let version_releases = release_lock_ids(attempt.read_set().ids);
    let families = attempt.read_set().families;
    if !exclusive_schedule && !may_delete_pub && version_releases.is_empty() {
        // The commit's locks, before its read: the families alone, and no
        // written id yet (`commit_txn` adds none).
        return locks::take_commit_locks(tx, ds, families).await;
    }
    locks::dataset_live_lock(&mut *tx, ds).await?;
    if exclusive_schedule || may_delete_pub {
        acquire_schedule_lock(&mut *tx, ds, exclusive_schedule).await?;
    }
    locks::take_family_locks(tx, ds, families, &[], &version_releases).await
}
