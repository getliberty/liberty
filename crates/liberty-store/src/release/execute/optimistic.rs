//! Optimistic release commit loop, prepare step, and `Store` release-limit
//! accessors.

use std::sync::Arc;

use liberty_core::{KeyColumnBounds, Policy, ReleaseLimits, TransactionId};
use liberty_mutate::ArrayKeys;

use super::locked::{commit_locked_limit, needs_locked_limit};
use super::plan_task::{
    ReleasePlanTask, current_timestamp, exempt_releases, load_and_group, run_plan,
    schedule_clamped_past_wall,
};
use super::unarchive::resolve_unarchives;
use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::release::{LockExec, ScheduledLockTargets, check_scheduled_lock_targets};
use crate::store::Store;
use crate::write::{
    CommitArgs, CommitBody, CommitError, CommitMode, CommitOutcome, CommitReceipt, CommitRequest,
    InvalidWrite, PurgeScope, ReleaseBatch, WriteGrants, deny_dataset_write, precheck_release,
};

enum ReleasePrepared {
    Answered(CommitOutcome),
    Write(CommitReceipt, Box<CommitArgs>),
}

impl Store {
    /// This store, enforcing `limits` on content release commits (such as
    /// `max_releases_per_dataset` and `max_versions_per_release`).
    #[must_use]
    pub fn with_release_limits(mut self, limits: ReleaseLimits) -> Self {
        let mut writer = (*self.writer).clone();
        writer.releases = limits;
        self.writer = Arc::new(writer);
        self
    }

    /// The content release limits enforced by release commits on this store.
    pub fn release_limits(&self) -> ReleaseLimits {
        self.writer.releases
    }
}

/// Executes a `CommitBody::Release` request atomically through `commit_txn`
/// (with `public.release_schedules` updated in the same Postgres transaction).
pub(crate) async fn commit_release(
    store: &Store,
    ds: &DatasetHandle,
    req: CommitRequest,
) -> Result<CommitOutcome, CommitError> {
    validate_release_request(store, ds, &req)?;
    let CommitRequest {
        txn,
        author,
        body,
        mode,
        array_keys,
        write_grants,
        ..
    } = req;
    if write_grants.is_deny_all() {
        return Err(deny_dataset_write());
    }
    let CommitBody::Release(batch) = body else {
        return Err(StoreError::Invariant("commit_release called on non-release body").into());
    };
    let batch = Arc::new(batch);
    let limits = store.release_limits();

    if needs_locked_limit(&batch, limits, mode) {
        return commit_locked_limit(
            store,
            ds,
            &txn,
            &author,
            &batch,
            array_keys,
            limits,
            write_grants,
        )
        .await;
    }

    run_optimistic_loop(
        store,
        ds,
        &txn,
        &author,
        &batch,
        mode,
        array_keys,
        limits,
        &write_grants,
    )
    .await
}

fn validate_release_request(
    store: &Store,
    ds: &DatasetHandle,
    req: &CommitRequest,
) -> Result<(), CommitError> {
    if store.writer.sequencer.is_halted(ds.id) {
        return Err(CommitError::SequencingHalted);
    }
    if req.txn.as_str().len() > KeyColumnBounds::MAX_TRANSACTION_ID_BYTES {
        return Err(InvalidWrite::TransactionIdTooLong {
            limit: KeyColumnBounds::MAX_TRANSACTION_ID_BYTES,
        }
        .into());
    }
    if !Policy::ReleaseVersions.applies(req.api_version) {
        return Err(InvalidWrite::ReleaseVersionsUnsupported.into());
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "optimistic release retry loop threads per-request write grants alongside snapshot inputs"
)]
async fn run_optimistic_loop(
    store: &Store,
    ds: &DatasetHandle,
    txn: &TransactionId,
    author: &crate::write::Author,
    batch: &Arc<ReleaseBatch>,
    mode: CommitMode,
    array_keys: ArrayKeys,
    limits: ReleaseLimits,
    write_grants: &WriteGrants,
) -> Result<CommitOutcome, CommitError> {
    let retries = store.writer.options.write.commit_retries;
    let mut pause = store.writer.options.write.commit_retry_pause.retry();
    for attempt_no in 0..=retries {
        if attempt_no > 0 {
            tokio::time::sleep(pause.next_delay()).await;
        }
        let prepared = prepare_optimistic(
            store,
            ds,
            txn,
            batch,
            mode,
            array_keys,
            limits,
            write_grants,
        )
        .await?;
        let (receipt, args) = match prepared {
            ReleasePrepared::Answered(outcome) => return Ok(outcome),
            ReleasePrepared::Write(receipt, args) => (receipt, *args),
        };
        if store
            .writer
            .write_args_detached(ds, txn, author, args)
            .await?
        {
            return Ok(CommitOutcome::Committed(receipt));
        }
    }
    Err(CommitError::Conflict)
}

#[expect(
    clippy::too_many_arguments,
    reason = "release optimistic prepare threads per-request write grants alongside snapshot inputs"
)]
async fn prepare_optimistic(
    store: &Store,
    ds: &DatasetHandle,
    txn: &TransactionId,
    batch: &Arc<ReleaseBatch>,
    mode: CommitMode,
    array_keys: ArrayKeys,
    limits: ReleaseLimits,
    write_grants: &WriteGrants,
) -> Result<ReleasePrepared, CommitError> {
    let mut loaded = load_optimistic_view(store, ds.id, txn, batch, limits).await?;
    precheck_release(batch, &loaded.docs, write_grants)?;
    let restored = resolve_unarchives(store, ds, batch.actions(), &mut loaded).await?;
    let mut planned = run_plan(ReleasePlanTask {
        write_limits: store.writer.options.write,
        release_limits: limits,
        batch: Arc::clone(batch),
        txn: txn.clone(),
        array_keys,
        loaded,
        restored_by_action: restored,
        write_grants: write_grants.clone(),
    })
    .await?;
    store
        .writer
        .authorizer
        .check(&planned.plan, &PurgeScope::None, write_grants)?;
    let targets = ScheduledLockTargets::collect(&planned.plan, exempt_releases(batch));
    if !targets.is_empty() {
        check_scheduled_lock_targets(LockExec::Pool(&store.writer.write_pool), ds.id, &targets)
            .await?;
    }
    planned.args.scheduled_lock_targets = targets;
    let receipt = CommitReceipt::new(txn.clone(), planned.plan);
    if mode == CommitMode::DryRun {
        return Ok(ReleasePrepared::Answered(CommitOutcome::DryRun(receipt)));
    }
    if planned.args.writes_nothing() && planned.args.schedule_ops.is_empty() {
        return Ok(ReleasePrepared::Answered(CommitOutcome::Committed(receipt)));
    }
    Ok(ReleasePrepared::Write(receipt, Box::new(planned.args)))
}

async fn load_optimistic_view(
    store: &Store,
    ds_id: i32,
    txn: &TransactionId,
    batch: &ReleaseBatch,
    limits: ReleaseLimits,
) -> Result<super::plan_task::LoadedView, CommitError> {
    let wall_now = current_timestamp()?;
    let max_bytes = store.writer.options.write.max_commit_bytes;
    let loaded = store
        .writer
        .write_pool
        .run(async |conn| {
            load_and_group(conn, ds_id, txn, batch, limits, max_bytes, wall_now).await
        })
        .await?;
    if schedule_clamped_past_wall(batch.actions(), wall_now, loaded.now) {
        return store
            .writer
            .write_pool
            .run(async |conn| {
                load_and_group(conn, ds_id, txn, batch, limits, max_bytes, loaded.now).await
            })
            .await;
    }
    Ok(loaded)
}
