//! The one locked commit transaction ([`Writer::run_locked_tx`]): take a
//! write connection and record its backend, begin, run the caller's body
//! (its locks, its read and plan), then `commit_txn` and the schedule ops,
//! `COMMIT`, and the answer to a failure: a lock refused before anything
//! was sent ([`OnLockTimeout`] says what its timeout means), or a write that
//! failed after it was sent (`Writer::answer_failure`, which settles a lost
//! connection). Every pessimistic commit runs through it: the guarded write
//! of an optimistic attempt, the locked attempt of an action, the limited
//! release commit and the comment thread write. Human review: transactions
//! and concurrency.

use liberty_core::TransactionId;
use sqlx::{Connection as _, PgConnection, Postgres, Transaction};

use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::release::apply_schedule_ops;
use crate::write::commit::error_map::CommitFailure;
use crate::write::commit::writer::{Next, Writer};
use crate::write::plan::CommitArgs;
use crate::write::{Author, CommitError, CommitOutcome, CommitReceipt, WriteConn};

/// What the body of a locked transaction decided.
pub(crate) enum TxStep<T, R> {
    /// Answered without a write: the transaction rolls back.
    Done(T),
    /// A lock statement failed before `commit_txn` was sent: the
    /// transaction rolls back and [`OnLockTimeout`] answers.
    LockFailed(sqlx::Error),
    /// Write this in the transaction, then commit it.
    Write(Box<LockedWrite<R>>),
}

impl<T, R> TxStep<T, R> {
    /// The same step with its answer `Done(t)` turned into `Done(f(t))`.
    pub(crate) fn map_done<U>(self, f: impl FnOnce(T) -> U) -> TxStep<U, R> {
        match self {
            Self::Done(done) => TxStep::Done(f(done)),
            Self::LockFailed(error) => TxStep::LockFailed(error),
            Self::Write(write) => TxStep::Write(write),
        }
    }
}

/// One `commit_txn` call (and its schedule ops) of transaction `txn`;
/// `receipt` answers once it lands (`()` when the caller keeps its own).
pub(crate) struct LockedWrite<R> {
    pub(crate) txn: TransactionId,
    pub(crate) author: Author,
    pub(crate) args: CommitArgs,
    pub(crate) receipt: R,
}

/// How a locked transaction ended.
pub(crate) enum TxEnd<T, R> {
    /// The body answered without a write.
    Done(T),
    /// The write landed (or was settled as landed).
    Committed(R),
    /// The plan went stale: an optimistic attempt plans again, a locked
    /// one answers conflict ([`TxEnd::into_outcome`]).
    Replan,
}

impl TxEnd<CommitOutcome, CommitReceipt> {
    /// The answer of a locked attempt, which never plans again.
    pub(crate) fn into_outcome(self) -> Result<CommitOutcome, CommitError> {
        match self {
            Self::Done(outcome) => Ok(outcome),
            Self::Committed(receipt) => Ok(CommitOutcome::Committed(receipt)),
            Self::Replan => Err(CommitError::Conflict),
        }
    }
}

/// What a lock or write that timed out (`55P03`, `57014`) answers: the
/// one policy every commit path names.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OnLockTimeout<'a> {
    /// The transaction id is named before the locks: look it up once (C2,
    /// W4 brief §5.1): taken answers `TransactionExists`, free `Conflict`.
    /// A client that reused an id gets the same answer with or without
    /// contention.
    LookUpTxn(&'a TransactionId),
    /// The id is named only under the lock (a comment thread's plan runs
    /// after its thread lock), so there is none to look up: `Conflict`.
    Conflict,
}

impl Writer {
    /// Runs `body` in one transaction on a write connection whose backend
    /// is recorded first, then writes and commits what it planned (see the
    /// module header). One connection; no statement outside the
    /// transaction but the backend lookup (and, after a failure, the C2
    /// lookup or the settlement on the pool).
    pub(crate) async fn run_locked_tx<T, R>(
        &self,
        ds: &DatasetHandle,
        on_timeout: OnLockTimeout<'_>,
        body: impl AsyncFnOnce(&mut PgConnection) -> Result<TxStep<T, R>, CommitError>,
    ) -> Result<TxEnd<T, R>, CommitError> {
        let mut body = Some(body);
        let conn = self.connect().await?;
        match self.run_locked_on(conn, ds, on_timeout, &mut body).await {
            Ok(end) => Ok(end),
            Err(LockedRun::Begin(error)) => {
                tracing::debug!(%error, "retrying BEGIN on a fresh write connection");
                let fresh = self
                    .write_pool
                    .acquire_fresh()
                    .await
                    .map_err(StoreError::from)?;
                self.run_locked_on(fresh, ds, on_timeout, &mut body)
                    .await
                    .map_err(LockedRun::into_commit)
            }
            Err(LockedRun::Commit(error)) => Err(error),
        }
    }

    async fn run_locked_on<T, R, F>(
        &self,
        mut conn: WriteConn,
        ds: &DatasetHandle,
        on_timeout: OnLockTimeout<'_>,
        body: &mut Option<F>,
    ) -> Result<TxEnd<T, R>, LockedRun>
    where
        F: AsyncFnOnce(&mut PgConnection) -> Result<TxStep<T, R>, CommitError>,
    {
        let backend = conn.backend();
        let mut tx = conn.begin().await.map_err(LockedRun::Begin)?;
        let body = body.take().ok_or_else(|| {
            LockedRun::Commit(StoreError::Invariant("locked tx body consumed once").into())
        })?;
        let write = match body(&mut tx).await.map_err(LockedRun::Commit)? {
            TxStep::Done(done) => {
                if rollback_ok(tx).await {
                    conn.keep();
                }
                return Ok(TxEnd::Done(done));
            }
            TxStep::LockFailed(error) => {
                drop(tx);
                drop(conn);
                return self
                    .refuse_lock(ds, on_timeout, error)
                    .await
                    .map_err(LockedRun::Commit);
            }
            TxStep::Write(write) => write,
        };
        let sent = self.write_in_tx(tx, ds.id, &write).await;
        let Err(error) = sent else {
            conn.keep();
            return Ok(TxEnd::Committed(write.receipt));
        };
        drop(conn);
        match self
            .answer_failure(ds, &write.txn, backend, &write.args, error)
            .await
            .map_err(LockedRun::Commit)?
        {
            Next::Committed => Ok(TxEnd::Committed(write.receipt)),
            Next::Replan => Ok(TxEnd::Replan),
        }
    }

    /// `commit_txn`, the schedule ops, then `COMMIT`; any failure rolls the
    /// transaction back and is returned for `answer_failure`.
    async fn write_in_tx<R>(
        &self,
        mut tx: Transaction<'_, Postgres>,
        ds: i32,
        write: &LockedWrite<R>,
    ) -> Result<(), sqlx::Error> {
        let (txn, author, args) = (&write.txn, &write.author, &write.args);
        let sent = match self.call_commit_txn(&mut *tx, ds, txn, author, args).await {
            Ok(()) => apply_schedule_ops(&mut tx, ds, author, &args.schedule_ops).await,
            Err(error) => Err(error),
        };
        match sent {
            Ok(()) => tx.commit().await,
            Err(error) => {
                drop(tx);
                Err(error)
            }
        }
    }

    /// The answer to a lock statement that failed before `commit_txn` was
    /// sent: nothing can have landed, so a lost connection is a store
    /// error, not an outcome to settle; the rest follows the C2 rules.
    async fn refuse_lock<T, R>(
        &self,
        ds: &DatasetHandle,
        on_timeout: OnLockTimeout<'_>,
        error: sqlx::Error,
    ) -> Result<TxEnd<T, R>, CommitError> {
        let failure = CommitFailure::of(&error);
        if failure == CommitFailure::Ambiguous {
            return Err(StoreError::from(error).into());
        }
        match self.after_failure(ds, on_timeout, failure, error).await? {
            Next::Replan => Ok(TxEnd::Replan),
            Next::Committed => Err(StoreError::Invariant("taking locks commits nothing").into()),
        }
    }
}

enum LockedRun {
    Begin(sqlx::Error),
    Commit(CommitError),
}

impl LockedRun {
    fn into_commit(self) -> CommitError {
        match self {
            Self::Begin(error) => StoreError::from(error).into(),
            Self::Commit(error) => error,
        }
    }
}

async fn rollback_ok(tx: Transaction<'_, Postgres>) -> bool {
    match tx.rollback().await {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!(%error, "dropping write connection after rollback failure");
            false
        }
    }
}
