//! The enqueue worker ([`WebhookEnqueue`]): follows each hooked dataset's
//! committed transaction log with a cursor and turns every transaction
//! into messages, one per (hook, document) it fires. A dataset's cursor
//! is locked (`FOR UPDATE SKIP LOCKED`) while its transactions are read
//! and decided, and the messages and the cursor's move commit together:
//! after a restart, or with several nodes, each transaction is enqueued
//! exactly once. A hook that does not open fails its messages (one per
//! transaction, against its first change: `profiles::unopened`) and the
//! others go on; a rule over its budget fails its message
//! (`evaluate`). A dataset that cannot be processed (a store error) keeps
//! its cursor and is tried again next pass; the others go on.
//!
//! The rules run inside the cursor's transaction, which then holds only
//! the cursor row: deciding outside it would let every node evaluate the
//! same dataset at once and throw all but one result away, and each run
//! is bounded by the rule deadline (`WebhookLimits::rule_timeout`).
//!
//! **Concurrency (human review):** the cursor lock and the atomic move.

use std::sync::Arc;
use std::time::Duration;

use liberty_core::{Timestamp, WebhookId, WebhookLimits};
use liberty_manage::webhook::HookProfile;
use liberty_store::{
    ChangedTxn, DatasetHandle, LogError, Materializer, NoCache, Seq, Store, StoreError,
    WebhookOutbox,
};

use super::super::{PeriodicTask, TickOutcome, WorkerKind};
use super::evaluate::{FireError, fire, operation};
use super::profiles::{Profiles, unopened};
use super::rows::Rows;

/// The enqueue worker.
pub(crate) struct WebhookEnqueue {
    store: Store,
    outbox: WebhookOutbox,
    profiles: Profiles,
    limits: WebhookLimits,
}

/// Records that `ds`'s transactions after `after` through `through` were
/// pruned by history retention before the worker read them: what they
/// would have fired is gone with them (the worker was down, or behind,
/// for longer than the retention window). Recorded, never silent; the
/// cursor goes on after them. Human review: concurrency.
fn pruned(ds: &DatasetHandle, after: u64, through: u64) {
    tracing::error!(
        liberty.worker = %WorkerKind::WEBHOOK_ENQUEUE,
        dataset = ds.id,
        after,
        through,
        "webhooks for transactions pruned by history retention were never enqueued"
    );
}

/// Why a pass failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum EnqueueError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Fire(#[from] FireError),
}

impl EnqueueError {
    /// Whether the dataset's log disagrees with itself: passing again
    /// gives the same answer.
    fn is_corrupt_log(&self) -> bool {
        matches!(
            self,
            Self::Log(LogError::Corrupt(_)) | Self::Fire(FireError::Log(LogError::Corrupt(_)))
        )
    }
}

impl WebhookEnqueue {
    pub(super) fn new(store: Store, profiles: Profiles, limits: WebhookLimits) -> Self {
        Self {
            outbox: store.webhook_outbox(),
            store,
            profiles,
            limits,
        }
    }

    /// Enqueues what `ds`'s next transactions fire; whether more are
    /// waiting. `Ok(false)` when another node holds its cursor. Every rule
    /// runs before the first message is inserted: the messages' foreign
    /// keys share their hooks' rows (`FOR KEY SHARE`) for one statement at
    /// the end, not for the whole pass.
    async fn dataset(&mut self, ds: &DatasetHandle) -> Result<bool, EnqueueError> {
        let lookback = self.limits.cursor_lookback;
        let Some(cursor) = self.outbox.lock_cursor(ds, lookback).await? else {
            return Ok(false);
        };
        let per_pass = self.limits.transactions_per_pass;
        // Gap-free: the cursor never moves past a position it did not
        // read, except one history retention deleted.
        let entries = match self.store.follow_log(ds, cursor.seq(), per_pass).await {
            Err(LogError::Pruned { after, through }) => {
                pruned(ds, after, through);
                cursor.commit(Seq::from(through)).await?;
                return Ok(true);
            }
            read => read?,
        };
        let Some(last) = entries.last().map(|entry| entry.seq) else {
            // Touching the cursor rotates the dataset to the back of the
            // visit order.
            let at = cursor.seq();
            cursor.commit(at).await?;
            return Ok(false);
        };
        let hooks = self.hooks(ds).await?;
        // Each transaction is read once: no document cache (`NoCache`).
        let bodies = Materializer::new(self.store.clone(), ds.clone(), Arc::new(NoCache));
        let read = entries.len();
        let mut rows = Rows::default();
        for entry in entries {
            let txn = Arc::new(ChangedTxn::decode(entry)?);
            self.transaction((ds, &bodies), &txn, &hooks, &mut rows)
                .await?;
        }
        let mut cursor = cursor;
        cursor.enqueue(&rows.messages()).await?;
        cursor.commit(last).await?;
        Ok(u64::try_from(read).is_ok_and(|read| read >= u64::from(per_pass)))
    }

    /// The enabled hooks of `ds`: opened, or (one failing never holds the
    /// others back) noted as not opening (`profiles::unopened`).
    async fn hooks(&mut self, ds: &DatasetHandle) -> Result<Hooks, EnqueueError> {
        let stored = self
            .outbox
            .hooks_of(&ds.scope.project, &ds.scope.dataset)
            .await?;
        let mut hooks = Hooks::default();
        for hook in stored.iter().filter(|hook| !hook.row.settings.is_disabled) {
            match self.profiles.open(hook) {
                Ok(profile) => hooks.opened.push(profile),
                Err(error) => {
                    unopened(&hook.row.id, &error);
                    hooks
                        .unopened
                        .push((hook.row.id.clone(), hook.row.created_at));
                }
            }
        }
        Ok(hooks)
    }

    /// Adds to `rows` what `txn` fires among `hooks` (those created by
    /// the time it committed): a message per (hook, document) it fires,
    /// and one failed message per hook that does not open, against its
    /// first change.
    async fn transaction(
        &self,
        (ds, bodies): (&DatasetHandle, &Materializer),
        txn: &Arc<ChangedTxn>,
        hooks: &Hooks,
        rows: &mut Rows,
    ) -> Result<(), EnqueueError> {
        let live: Vec<Arc<HookProfile>> = hooks
            .opened
            .iter()
            .filter(|hook| hook.created_at <= txn.committed_at)
            .cloned()
            .collect();
        if !live.is_empty() {
            let budget = (&self.limits, self.profiles.query_limits());
            let (fired, _work) = fire((&self.store, ds, bodies), txn, &live, budget).await?;
            rows.fired(&fired, &live, txn);
        }
        let first = txn.docs.first();
        for (hook, created_at) in &hooks.unopened {
            if let Some(first) = first
                && *created_at <= txn.committed_at
            {
                rows.unopened(hook, txn, (&first.id, operation(&first.kind)));
            }
        }
        Ok(())
    }
}

/// A dataset's enabled hooks: opened, and those that do not open (id,
/// created at).
#[derive(Default)]
struct Hooks {
    opened: Vec<Arc<HookProfile>>,
    unopened: Vec<(WebhookId, Timestamp)>,
}

impl PeriodicTask for WebhookEnqueue {
    type Error = EnqueueError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::WEBHOOK_ENQUEUE
    }

    fn period(&self) -> Duration {
        self.limits.poll
    }

    async fn tick(&mut self) -> Result<TickOutcome, EnqueueError> {
        let datasets = self
            .outbox
            .hooked_datasets(self.limits.datasets_per_pass)
            .await?;
        let mut more = false;
        for ds in &datasets {
            match self.dataset(ds).await {
                Ok(waiting) => more |= waiting,
                // Its cursor stays where it was, never past the corrupt
                // transaction: the dataset's hooks wait for an operator.
                Err(error) if error.is_corrupt_log() => tracing::error!(
                    liberty.worker = %WorkerKind::WEBHOOK_ENQUEUE,
                    dataset = ds.id,
                    %error,
                    "a dataset's log cannot be followed; its webhooks stop here until it is repaired"
                ),
                // Its cursor stays where it was: tried again next pass.
                Err(error) => tracing::error!(
                    liberty.worker = %WorkerKind::WEBHOOK_ENQUEUE,
                    dataset = ds.id,
                    %error,
                    "webhook enqueue failed for a dataset; retrying it next pass"
                ),
            }
        }
        self.outbox.drop_idle_cursors().await?;
        Ok(if more {
            TickOutcome::MoreWork
        } else {
            TickOutcome::Idle
        })
    }
}
