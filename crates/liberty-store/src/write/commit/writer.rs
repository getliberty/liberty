//! The commit loop of one node ([`Writer`]): prepare (read and plan),
//! write, then the C2 rules for a write that failed.

use std::future::Future;
use std::sync::Arc;

use liberty_core::{ReleaseLimits, TransactionId};
use tracing::Instrument as _;

use crate::catalog::DatasetHandle;
use crate::config::StoreOptions;
use crate::error::StoreError;
use crate::log::Sequencer;
use crate::pool::{StatementSink, TrackedPool};
use crate::release::{LockExec, ScheduleOp};
use crate::sqlstate::ErrorType;
use crate::write::commit::attempt::Attempt;
use crate::write::commit::call;
use crate::write::commit::error_map::{CommitFailure, ReplanCause};
use crate::write::commit::locked_tx::OnLockTimeout;
use crate::write::commit::outcome::{Backend, Outcome, Unsettled, settle};
use crate::write::commit::prepare::Prepared;
use crate::write::plan::CommitArgs;
use crate::write::{
    Author, CommitError, CommitMode, CommitOutcome, CommitPool, CommitRequest, WriteAuthorizer,
    WriteConn,
};

/// The write path of one node: the write pool, the read pool selections
/// evaluate on, and the sequencer commits are scheduled on.
#[derive(Debug, Clone)]
pub(crate) struct Writer {
    pub(crate) write_pool: CommitPool,
    pub(crate) commit_statements: StatementSink,
    pub(crate) read_pool: TrackedPool,
    pub(crate) options: StoreOptions,
    pub(crate) releases: ReleaseLimits,
    pub(crate) sequencer: Sequencer,
    pub(crate) authorizer: Arc<dyn WriteAuthorizer>,
}

/// What the loop does after `commit_txn` failed and was not an answer.
pub(super) enum Next {
    Replan,
    Committed,
}

impl Writer {
    /// Commits `req` into `ds` (see `Store::commit`).
    pub(crate) async fn commit(
        self: &Arc<Self>,
        ds: &DatasetHandle,
        req: CommitRequest,
    ) -> Result<CommitOutcome, CommitError> {
        self.commit_with_schedule_ops(ds, req, Vec::new()).await
    }

    /// Commits `req` into `ds`, atomically applying `extra_schedule_ops` inside
    /// the same Postgres transaction as `commit_txn` (used by the release
    /// scheduler to persist `error.message` and park `release_schedules` in one
    /// atomic transaction).
    pub(crate) async fn commit_with_schedule_ops(
        self: &Arc<Self>,
        ds: &DatasetHandle,
        req: CommitRequest,
        extra_schedule_ops: Vec<ScheduleOp>,
    ) -> Result<CommitOutcome, CommitError> {
        let retries = self.options.write.commit_retries;
        if self.sequencer.is_halted(ds.id) {
            return Err(CommitError::SequencingHalted);
        }
        let (attempt, author, mode) = Attempt::of(req)?;
        let mut pause = self.options.write.commit_retry_pause.retry();
        for attempt_no in 0..=retries {
            if attempt_no > 0 {
                tokio::time::sleep(pause.next_delay()).await;
            }
            if attempt_no == retries && attempt.locks_families() && mode == CommitMode::Commit {
                return self
                    .commit_locked(ds, &attempt, &author, extra_schedule_ops)
                    .await;
            }
            let (receipt, mut args) = match self
                .prepare(LockExec::Pool(&self.write_pool), ds, &attempt, mode)
                .await?
            {
                Prepared::Answered(outcome) => return Ok(outcome),
                Prepared::Write(write) => (write.receipt, write.args),
            };
            args.schedule_ops.extend(extra_schedule_ops.iter().cloned());
            // Schedules the sequencer itself (`write_args_detached`).
            if self
                .write_args_detached(ds, &attempt.txn, &author, args)
                .await?
            {
                return Ok(CommitOutcome::Committed(receipt));
            }
        }
        Err(CommitError::Conflict)
    }

    /// The write step: `commit_txn` on a connection whose backend is
    /// recorded first, so a lost connection can be settled. Commits carrying
    /// `schedule_ops` or `scheduled_lock_targets` use `write_guarded` so
    /// Tier 2b/3 advisory locks, in-transaction lock re-checks, `commit_txn`,
    /// and `apply_schedule_ops` run in one Postgres transaction.
    async fn write(
        &self,
        ds: &DatasetHandle,
        txn: TransactionId,
        author: Author,
        args: CommitArgs,
    ) -> Result<Next, CommitError> {
        if !args.schedule_ops.is_empty() || !args.scheduled_lock_targets.is_empty() {
            return self.write_guarded(ds, txn, author, args).await;
        }
        let mut conn = self.connect().await?;
        let backend = conn.backend();
        let sent = self
            .call_commit_txn(&mut *conn, ds.id, &txn, &author, &args)
            .await;
        let Err(error) = sent else {
            conn.keep();
            return Ok(Next::Committed);
        };
        drop(conn);
        self.answer_failure(ds, &txn, backend, &args, error).await
    }

    /// A write-pool connection and its cached Postgres backend identity
    /// (`store/commit-backend-roundtrip`), recorded once when the physical
    /// connection opens so a commit whose connection is lost can be settled
    /// without a per-write `Backend::of` round trip.
    pub(super) async fn connect(&self) -> Result<WriteConn, CommitError> {
        Ok(self.write_pool.acquire().await.map_err(StoreError::from)?)
    }

    /// Runs [`Writer::write`] on a detached task for a pre-encoded `args`
    /// (used by release execution so it shares one commit/settle/sequencer path).
    pub(crate) async fn write_args_detached(
        self: &Arc<Self>,
        ds: &DatasetHandle,
        txn: &TransactionId,
        author: &Author,
        args: CommitArgs,
    ) -> Result<bool, CommitError> {
        let (this, task_ds) = (Arc::clone(self), ds.clone());
        let (txn, author) = (txn.clone(), author.clone());
        let work = async move { this.write(&task_ds, txn, author, args).await };
        Ok(matches!(
            self.detached(ds.id, work).await??,
            Next::Committed
        ))
    }

    /// Runs `work` (a write step) on its own task, then schedules the
    /// sequencer when its answer says the commit landed or may have
    /// ([`Landing`], review S7): once sent, a commit runs to its answer and
    /// is stamped now even when its caller went away (a client disconnect
    /// drops the handler), not at the next sweep. A guard dropped with the
    /// caller would schedule before the commit lands, and the cycle would
    /// find nothing.
    pub(crate) async fn detached<A>(
        &self,
        ds: i32,
        work: impl Future<Output = A> + Send + 'static,
    ) -> Result<A, StoreError>
    where
        A: Landing + Send + 'static,
    {
        let sequencer = self.sequencer.clone();
        let answer = async move {
            let answer = work.await;
            if answer.landed() {
                sequencer.schedule(ds);
            }
            answer
        };
        Ok(tokio::spawn(answer.in_current_span()).await?)
    }

    /// What a `commit_txn` (or its transaction's `COMMIT`) that failed
    /// after it was sent means: a lost connection is settled (`outcome`),
    /// anything else follows the C2 rules.
    pub(super) async fn answer_failure(
        &self,
        ds: &DatasetHandle,
        txn: &TransactionId,
        backend: Backend,
        args: &CommitArgs,
        error: sqlx::Error,
    ) -> Result<Next, CommitError> {
        let failure = CommitFailure::of(&error);
        if failure != CommitFailure::Ambiguous {
            let on_timeout = OnLockTimeout::LookUpTxn(txn);
            return self.after_failure(ds, on_timeout, failure, error).await;
        }
        tracing::warn!(dataset = ds.id, error.type = %ErrorType::of(&error), "commit connection lost; settling its outcome");
        let at = args
            .at
            .ok_or(StoreError::Invariant("a commit that writes has a time"))?;
        let wait = self.options.write.commit_outcome_wait;
        match settle(&self.write_pool, backend, ds.id, txn, at, wait).await {
            Ok(Outcome::Committed) => Ok(Next::Committed),
            Ok(Outcome::TakenByAnother) => Err(CommitError::TransactionExists),
            Ok(Outcome::NotCommitted) => Ok(Next::Replan),
            Err(unsettled) => {
                report_unsettled(ds.id, &unsettled);
                Err(CommitError::OutcomeUnknown)
            }
        }
    }

    /// The C2 rules for a `commit_txn` or a commit lock that failed with an
    /// answer; `on_timeout` says what a timeout answers.
    pub(super) async fn after_failure(
        &self,
        ds: &DatasetHandle,
        on_timeout: OnLockTimeout<'_>,
        failure: CommitFailure,
        error: sqlx::Error,
    ) -> Result<Next, CommitError> {
        match failure {
            CommitFailure::TransactionExists => Err(CommitError::TransactionExists),
            CommitFailure::Replan(cause) => {
                if cause == ReplanCause::Deadlock {
                    tracing::error!(dataset = ds.id, error.type = %ErrorType::of(&error), "unexpected commit deadlock, see liberty-store/src/locks.rs");
                }
                Ok(Next::Replan)
            }
            CommitFailure::TimedOut => match on_timeout {
                OnLockTimeout::LookUpTxn(txn)
                    if call::txn_exists(&self.write_pool, ds.id, txn).await? =>
                {
                    Err(CommitError::TransactionExists)
                }
                OnLockTimeout::LookUpTxn(_) | OnLockTimeout::Conflict => Err(CommitError::Conflict),
            },
            CommitFailure::DatasetGone => Err(StoreError::DatasetNotFound(ds.scope.clone()).into()),
            CommitFailure::MirrorReplica => {
                Err(StoreError::ReadOnlyMirrorReplica(ds.scope.clone()).into())
            }
            CommitFailure::Malformed => {
                Err(
                    StoreError::refused_write(ds.id, "the write path refused its own call", error)
                        .into(),
                )
            }
            CommitFailure::Fault | CommitFailure::Ambiguous => Err(StoreError::from(error).into()),
        }
    }
}

/// Whether a commit's answer says it landed or may have: the sequencer is
/// scheduled for it ([`Writer::detached`]).
pub(crate) trait Landing {
    fn landed(&self) -> bool;
}

impl Landing for Result<Next, CommitError> {
    fn landed(&self) -> bool {
        matches!(self, Ok(Next::Committed) | Err(CommitError::OutcomeUnknown))
    }
}

impl Landing for Result<CommitOutcome, CommitError> {
    fn landed(&self) -> bool {
        matches!(
            self,
            Ok(CommitOutcome::Committed(_)) | Err(CommitError::OutcomeUnknown)
        )
    }
}

/// Only the backend timeout contains safe diagnostic text (pid and wait).
/// PostgreSQL errors may quote document values. Human review: telemetry.
pub(super) fn report_unsettled(dataset: i32, unsettled: &Unsettled) {
    const MESSAGE: &str = "commit outcome unknown";
    match unsettled {
        Unsettled::Database(error) => {
            tracing::error!(dataset, error.type = %ErrorType::of(error), "{MESSAGE}");
        }
        Unsettled::BackendAlive { .. } => {
            tracing::error!(dataset, %unsettled, "{MESSAGE}");
        }
    }
}
