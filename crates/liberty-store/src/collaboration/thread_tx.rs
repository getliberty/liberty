//! Transaction-scoped per-thread advisory locking for Comments v2 mutations
//! (human review: transactions and concurrency).
//!
//! Serializes reply creation, `PATCH` cascades, `DELETE` cascades, and
//! reactions per `(collaboration_store_id, root_comment_id)` inside ONE
//! Postgres transaction under the thread's lock
//! (`locks::take_collaboration_thread_lock`, then the family locks inside
//! `commit_txn`; the order: `crate::locks`).
//!
//! Never holds two thread locks simultaneously: when targeting a reply whose
//! `parentCommentId` is `root`, the first transaction ends (releasing the
//! initial lock) and a second one takes the root thread's lock before
//! calling the planner. Each is one `Writer::run_locked_tx`.

use std::sync::Arc;

use liberty_core::DatasetScope;
use sqlx::PgConnection;

use super::catalog::{StoredCommentRow, get_comment_with_parent_on, list_replies_on};
use super::handle::CollaborationStoreHandle;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::locks;
use crate::mirror::{ScopeMirrorGuard, ensure_not_mirrored_scope_in_tx};
use crate::store::Store;
use crate::write::{
    CommitError, CommitOutcome, CommitReceipt, CommitRequest, Landing, OnLockTimeout, TxEnd,
    TxStep, Writer,
};

/// Snapshot of a comment (and optionally its direct replies) read inside an
/// exclusively locked thread transaction.
#[derive(Debug, Clone)]
pub struct LockedThreadSnapshot {
    /// The addressed comment document, or `None` if absent.
    pub target: Option<StoredCommentRow>,
    /// Direct replies when `load_replies` was requested (`Vec::new()` for
    /// replies or missing targets).
    pub replies: Vec<StoredCommentRow>,
}

/// Pure planning decision produced inside [`Store::commit_collaboration_thread`].
pub enum ThreadPlan<E> {
    /// Commit this request atomically inside the locked transaction.
    Commit(CommitRequest),
    /// Succeed without writing (e.g. `DELETE` of an absent comment).
    NoOp,
    /// Abort the transaction and return a domain/API error.
    Abort(E),
}

/// Successful result of [`Store::commit_collaboration_thread`].
#[derive(Debug)]
pub enum ThreadCommitOutcome {
    /// The commit landed (or dry-ran / wrote nothing).
    Committed(CommitOutcome),
    /// The planner returned [`ThreadPlan::NoOp`].
    NoOp,
}

/// Error returned by [`Store::commit_collaboration_thread`].
#[derive(Debug)]
pub enum ThreadCommitError<E> {
    /// Store / commit-path failure.
    Commit(CommitError),
    /// Domain/API failure returned by the planner callback.
    Aborted(E),
}

/// What one locked thread transaction answered without a write of its own.
enum ThreadDone<E> {
    /// The target is a reply of another root: lock that root instead.
    Redirect(String),
    /// The planner's [`ThreadPlan::NoOp`].
    NoOp,
    /// The planner's [`ThreadPlan::Abort`].
    Aborted(E),
    /// The commit dry-ran or wrote nothing.
    Answered(CommitOutcome),
}

struct ThreadJob {
    writer: Arc<Writer>,
    ds: DatasetHandle,
    target_id: String,
    load_replies: bool,
    max_replies: usize,
}

impl Store {
    /// Executes a thread-serialized Comments v2 mutation (reply create,
    /// `PATCH`, `DELETE`, or reaction) inside one advisory-locked Postgres
    /// transaction, eliminating TOCTOU races between concurrent replies and
    /// parent cascades.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub async fn commit_collaboration_thread<E, F>(
        &self,
        handle: &CollaborationStoreHandle,
        scope: &DatasetScope,
        target_id: &str,
        load_replies: bool,
        plan: F,
    ) -> Result<ThreadCommitOutcome, ThreadCommitError<E>>
    where
        E: Send + 'static,
        F: FnOnce(LockedThreadSnapshot) -> ThreadPlan<E> + Send + 'static,
    {
        if self.writer.sequencer.is_halted(handle.id()) {
            return Err(ThreadCommitError::Commit(CommitError::SequencingHalted));
        }
        let job = ThreadJob {
            writer: Arc::clone(&self.writer),
            ds: handle.dataset_handle(scope),
            target_id: target_id.to_owned(),
            load_replies,
            max_replies: self
                .writer
                .options
                .write
                .max_delete_by_query
                .saturating_sub(1),
        };
        let work = async move { job.execute(plan).await };
        self.writer
            .detached(handle.id(), work)
            .await
            .map_err(|err| ThreadCommitError::Commit(err.into()))?
    }
}

impl<E> Landing for Result<ThreadCommitOutcome, ThreadCommitError<E>> {
    fn landed(&self) -> bool {
        matches!(
            self,
            Ok(ThreadCommitOutcome::Committed(CommitOutcome::Committed(_)))
                | Err(ThreadCommitError::Commit(CommitError::OutcomeUnknown))
        )
    }
}

impl ThreadJob {
    /// Locks the target's thread and plans under the lock; a reply of
    /// another root ends that transaction and locks its root in a second
    /// one (one redirect at most). The thread lock is taken before the plan
    /// names the transaction, so a lock timeout has no id to look up (C2)
    /// and answers conflict ([`OnLockTimeout::Conflict`]).
    async fn execute<E, F>(self, plan: F) -> Result<ThreadCommitOutcome, ThreadCommitError<E>>
    where
        F: FnOnce(LockedThreadSnapshot) -> ThreadPlan<E>,
    {
        let mut planner = Some(plan);
        let mut lock_root = self.target_id.clone();
        for may_redirect in [true, false] {
            let body = async |tx: &mut PgConnection| {
                self.locked_step(tx, &lock_root, may_redirect, &mut planner)
                    .await
            };
            let end = self
                .writer
                .run_locked_tx(&self.ds, OnLockTimeout::Conflict, body)
                .await
                .map_err(ThreadCommitError::Commit)?;
            return match end {
                TxEnd::Done(ThreadDone::Redirect(root)) => {
                    lock_root = root;
                    continue;
                }
                TxEnd::Done(ThreadDone::NoOp) => Ok(ThreadCommitOutcome::NoOp),
                TxEnd::Done(ThreadDone::Aborted(err)) => Err(ThreadCommitError::Aborted(err)),
                TxEnd::Done(ThreadDone::Answered(outcome)) => {
                    Ok(ThreadCommitOutcome::Committed(outcome))
                }
                TxEnd::Committed(receipt) => Ok(ThreadCommitOutcome::Committed(
                    CommitOutcome::Committed(receipt),
                )),
                TxEnd::Replan => Err(ThreadCommitError::Commit(CommitError::Conflict)),
            };
        }
        Err(ThreadCommitError::Commit(
            StoreError::Invariant("thread lock redirect exhausted").into(),
        ))
    }

    /// The body of one locked thread transaction: the thread lock, the
    /// snapshot under it, then the planner's decision.
    async fn locked_step<E, F>(
        &self,
        tx: &mut PgConnection,
        lock_root: &str,
        may_redirect: bool,
        planner: &mut Option<F>,
    ) -> Result<TxStep<ThreadDone<E>, CommitReceipt>, CommitError>
    where
        F: FnOnce(LockedThreadSnapshot) -> ThreadPlan<E>,
    {
        match ensure_not_mirrored_scope_in_tx(tx, &self.ds.scope).await? {
            ScopeMirrorGuard::Allowed => {}
            ScopeMirrorGuard::Mirrored => {
                return Err(StoreError::ReadOnlyMirrorReplica(self.ds.scope.clone()).into());
            }
            ScopeMirrorGuard::LockFailed(error) => return Ok(TxStep::LockFailed(error)),
        }
        if let Err(error) = locks::take_collaboration_thread_lock(tx, self.ds.id, lock_root).await {
            return Ok(TxStep::LockFailed(error));
        }
        let found = get_comment_with_parent_on(&mut *tx, self.ds.id, &self.target_id).await?;
        if may_redirect
            && let Some((_, Some(root_id))) = &found
            && root_id != lock_root
        {
            return Ok(TxStep::Done(ThreadDone::Redirect(root_id.clone())));
        }
        let replies = match &found {
            Some((row, None)) if self.load_replies => {
                list_replies_on(&mut *tx, self.ds.id, &row.id, self.max_replies).await?
            }
            _ => Vec::new(),
        };
        let snapshot = LockedThreadSnapshot {
            target: found.map(|(row, _)| row),
            replies,
        };
        let plan = planner
            .take()
            .ok_or(StoreError::Invariant("thread planner consumed twice"))?;
        Ok(match plan(snapshot) {
            ThreadPlan::Commit(req) => self
                .writer
                .plan_request_locked(tx, &self.ds, req)
                .await?
                .map_done(ThreadDone::Answered),
            ThreadPlan::NoOp => TxStep::Done(ThreadDone::NoOp),
            ThreadPlan::Abort(err) => TxStep::Done(ThreadDone::Aborted(err)),
        })
    }
}
