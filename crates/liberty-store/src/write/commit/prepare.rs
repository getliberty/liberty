//! One attempt up to its write (R and P of W4 brief §1): the read step,
//! the answers it alone decides (C2, the byte budget), the plan, and what
//! needs no write (a dry run, a plan that writes nothing). Both attempt
//! kinds share it: the optimistic one reads on the write pool, the locked
//! one (`locked`) on its transaction under its locks.

use std::collections::BTreeSet;
use std::sync::Arc;

use liberty_core::{Clock as _, Perspective};
use liberty_groq::{Caller, DateTime, GroqVersion};
use sqlx::PgConnection;

use crate::catalog::DatasetHandle;
use crate::clock::SystemClock;
use crate::error::StoreError;
use crate::pushdown::SqlPlanner;
use crate::release::{LockExec, ScheduledLockTargets};
use crate::source::PgSource;
use crate::write::commit::attempt::Attempt;
use crate::write::commit::budget::CommitBytes;
use crate::write::commit::locked_tx::{LockedWrite, TxStep};
use crate::write::commit::read::{Read, read};
use crate::write::commit::writer::Writer;
use crate::write::plan::{CommitArgs, Planned, Selections, Selector, plan};
use crate::write::{
    Author, CommitError, CommitMode, CommitOutcome, CommitReceipt, CommitRequest, PurgeScope,
    deny_dataset_write, locate_denied_purge,
};

/// An attempt planned.
pub(super) enum Prepared {
    /// Answered without a write: a dry run, or a plan that writes
    /// nothing.
    Answered(CommitOutcome),
    /// To write (boxed: the plan and its encoded rows are the large
    /// variant, moved once per attempt).
    Write(Box<ToWrite>),
}

/// A planned write: `args` for `commit_txn`; `receipt` answers once it
/// lands.
pub(super) struct ToWrite {
    pub(super) receipt: CommitReceipt,
    pub(super) args: CommitArgs,
}

impl Writer {
    /// Plans `req` on the open transaction `tx`, under the locks its caller
    /// took: the last step of a locked transaction's body (`locked_tx`).
    pub(crate) async fn plan_request_locked(
        &self,
        tx: &mut PgConnection,
        ds: &DatasetHandle,
        req: CommitRequest,
    ) -> Result<TxStep<CommitOutcome, CommitReceipt>, CommitError> {
        let (attempt, author, mode) = Attempt::of(req)?;
        self.plan_locked(tx, ds, &attempt, &author, mode).await
    }

    /// [`Writer::prepare`] on the open transaction `tx`, as a locked
    /// transaction's step: an answer, or the write to commit.
    pub(super) async fn plan_locked(
        &self,
        tx: &mut PgConnection,
        ds: &DatasetHandle,
        attempt: &Attempt,
        author: &Author,
        mode: CommitMode,
    ) -> Result<TxStep<CommitOutcome, CommitReceipt>, CommitError> {
        Ok(
            match self.prepare(LockExec::Conn(tx), ds, attempt, mode).await? {
                Prepared::Answered(outcome) => TxStep::Done(outcome),
                Prepared::Write(write) => TxStep::Write(Box::new(LockedWrite {
                    txn: attempt.txn.clone(),
                    author: author.clone(),
                    args: write.args,
                    receipt: write.receipt,
                })),
            },
        )
    }

    /// Reads `attempt`'s documents through `executor` and plans them.
    /// One read statement, then the plan (O(read bytes + patch work)).
    pub(super) async fn prepare(
        &self,
        mut exec: LockExec<'_>,
        ds: &DatasetHandle,
        attempt: &Attempt,
        mode: CommitMode,
    ) -> Result<Prepared, CommitError> {
        if attempt.write_grants.is_deny_all() {
            return Err(deny_dataset_write());
        }
        let mut budget = CommitBytes::new(self.options.write.max_commit_bytes);
        let txn = Some(attempt.txn.as_str());
        let read = exec
            .run(async |conn| read(conn, ds.id, txn, attempt.read_set(), &mut budget).await)
            .await?;
        if read.txn_exists {
            return Err(CommitError::TransactionExists);
        }
        if let Some(over) = read.too_large {
            return Err(over.into());
        }
        let mut planned = self.plan(ds, attempt, read, budget).await?;
        let purge = PurgeScope::of(&attempt.body, &planned.plan);
        self.authorizer
            .check(&planned.plan, &purge, &attempt.write_grants)
            .map_err(|denied| locate_denied_purge(&attempt.body, denied))?;
        let targets = ScheduledLockTargets::collect(&planned.plan, BTreeSet::new());
        crate::release::check_scheduled_lock_targets(exec, ds.id, &targets).await?;
        planned.args.scheduled_lock_targets = targets;
        let receipt = CommitReceipt::new(attempt.txn.clone(), planned.plan);
        if mode == CommitMode::DryRun {
            return Ok(Prepared::Answered(CommitOutcome::DryRun(receipt)));
        }
        if planned.args.writes_nothing() {
            return Ok(Prepared::Answered(CommitOutcome::Committed(receipt)));
        }
        Ok(Prepared::Write(Box::new(ToWrite {
            receipt,
            args: planned.args,
        })))
    }

    /// Plans one attempt: inline when it reads little and selects nothing,
    /// else on the blocking pool (W4 brief §3.2).
    async fn plan(
        &self,
        ds: &DatasetHandle,
        attempt: &Attempt,
        read: Read,
        budget: CommitBytes,
    ) -> Result<Planned, CommitError> {
        let limits = self.options.write;
        let selections = if attempt.body.selects_by_query() {
            Some(self.selections(ds, attempt).await?)
        } else {
            None
        };
        if selections.is_none() && read.body_bytes() <= limits.inline_plan_bytes {
            return plan(attempt.input(read, budget, &limits), None);
        }
        let attempt = attempt.clone();
        let input = move || plan(attempt.input(read, budget, &limits), selections);
        tokio::task::spawn_blocking(input)
            .await
            .map_err(StoreError::from)?
    }

    /// A snapshot of `ds` for `attempt`'s query selections, on the read
    /// pool, within the request's query memory and in its GROQ dialect.
    pub(super) async fn selections(
        &self,
        ds: &DatasetHandle,
        attempt: &Attempt,
    ) -> Result<Selections, StoreError> {
        let selection_access = attempt.selection_access.clone();
        let source = PgSource::open(
            &self.read_pool,
            &self.options,
            attempt.selection_memory,
            &ds.scope,
            &Perspective::Raw,
            move |_| selection_access,
            Arc::new(SqlPlanner::default()),
        )
        .await?;
        let now = DateTime::from(SystemClock.timestamp()?);
        Ok(Selections {
            selector: Selector::new(
                source,
                (now, Caller::in_dataset(&ds.scope, Some(&attempt.selector))),
                GroqVersion::for_api(attempt.api_version),
                attempt.selection_access.clone(),
            ),
            dataset: ds.id,
        })
    }
}
