//! Terminal failure handling for scheduled releases: atomically writes
//! `error.message` onto `_.releases.<id>` and parks `public.release_schedules`
//! inside ONE Postgres transaction (`ScheduleOp::Park`) using a deterministic
//! idempotent `TransactionId` (`sched-err:<release>:<rev>`), eliminating crash
//! split-brain and exhaustive-matching every `CommitError`.

use liberty_core::{ApiVersion, EvaluationMemory, ReleaseId, ReleaseLimits, Rev, TransactionId};
use liberty_mutate::{ArrayKeys, MutationErrorKind};
use liberty_value::{Array, Object, Value};

use super::claim::ClaimedSchedule;
use super::worker::derived_scheduler_txn_id;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::release::schedule::{ScheduleOp, attempts_i32, delete_schedule_if_rev};
use crate::release::view::release_doc_id;
use crate::store::Store;
use crate::write::{
    Author, CommitBody, CommitError, CommitMode, CommitPool, CommitRequest, MutationBatch,
    WriteGrants,
};

/// Typed outcome of attempting to record `error.message` on `_.releases.<id>`
/// and park `public.release_schedules` atomically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecordErrorOutcome {
    /// `error.message` was written onto `_.releases.<id>` and the schedule row
    /// was parked in the same transaction (or the deterministic error txn
    /// already committed on a prior attempt).
    Recorded,
    /// `_.releases.<id>` changed revision or was deleted concurrently before
    /// the error patch landed.
    Stale,
    /// Recording hit transient commit contention (`Conflict` or
    /// `OutcomeUnknown`); the caller leaves the row unparked so the next tick
    /// retries recording `error.message` instead of dropping it silently.
    TransientFailure,
}

/// Atomically records `message` on `_.releases.<id>.error.message` and parks
/// the schedule row (`claimed_until = 'infinity'`, `attempts >= max_attempts`,
/// updated `release_rev`) inside one `commit_txn` transaction.
pub(super) async fn fail_terminal(
    store: &Store,
    limits: ReleaseLimits,
    job: &ClaimedSchedule,
    message: &str,
) -> Result<RecordErrorOutcome, StoreError> {
    let outcome = record_and_park(store, limits, job, message).await?;
    match outcome {
        RecordErrorOutcome::Recorded => {}
        RecordErrorOutcome::Stale => {
            delete_schedule_if_rev(
                &store.writer.write_pool,
                job.dataset.id,
                &job.release_id,
                &job.release_rev,
            )
            .await?;
        }
        RecordErrorOutcome::TransientFailure => {
            release_claim_for_error_retry(
                &store.writer.write_pool,
                job.dataset.id,
                &job.release_id,
                &job.release_rev,
                limits.max_attempts,
            )
            .await?;
        }
    }
    Ok(outcome)
}

async fn record_and_park(
    store: &Store,
    limits: ReleaseLimits,
    job: &ClaimedSchedule,
    message: &str,
) -> Result<RecordErrorOutcome, StoreError> {
    let err_txn = derived_scheduler_txn_id("sched-err", &job.release_id, &job.release_rev)?;
    let park_op = ScheduleOp::Park {
        release_id: job.release_id.clone(),
        expected_rev: job.release_rev.clone(),
        new_rev: Rev::from(err_txn.clone()),
        min_attempts: attempts_i32(limits.max_attempts)?,
    };
    let req = build_error_patch_request(err_txn, &job.release_id, &job.release_rev, message)?;
    let res = store
        .writer
        .commit_with_schedule_ops(&job.dataset, req, vec![park_op])
        .await;
    classify_record_result(job, res)
}

fn classify_record_result(
    job: &ClaimedSchedule,
    result: Result<crate::write::CommitOutcome, CommitError>,
) -> Result<RecordErrorOutcome, StoreError> {
    match result {
        Ok(_) | Err(CommitError::TransactionExists) => Ok(RecordErrorOutcome::Recorded),
        Err(CommitError::Mutation(err))
            if matches!(
                err.kind,
                MutationErrorKind::RevisionMismatch(_) | MutationErrorKind::NotFound
            ) =>
        {
            Ok(RecordErrorOutcome::Stale)
        }
        Err(CommitError::Conflict | CommitError::OutcomeUnknown) => {
            tracing::warn!(
                dataset = job.dataset.id,
                release = %job.release_id,
                "transient commit failure recording release error.message; will retry on next tick"
            );
            Ok(RecordErrorOutcome::TransientFailure)
        }
        Err(CommitError::Store(err)) => Err(err),
        Err(CommitError::SequencingHalted) => Err(StoreError::Invariant(
            "dataset sequencing halted while recording scheduled release error",
        )),
        Err(
            err @ (CommitError::Mutation(_)
            | CommitError::Action { .. }
            | CommitError::Release { .. }
            | CommitError::Variant { .. }
            | CommitError::Selection { .. }
            | CommitError::Invalid(_)
            | CommitError::PermissionDenied { .. }
            | CommitError::NotImplemented(_)),
        ) => {
            tracing::error!(
                dataset = job.dataset.id,
                release = %job.release_id,
                error = %err,
                "scheduler error.message patch was unexpectedly refused by commit"
            );
            Err(StoreError::Invariant(
                "scheduler error.message patch was refused by commit",
            ))
        }
    }
}

fn build_error_patch_request(
    txn: TransactionId,
    release: &ReleaseId,
    release_rev: &Rev,
    message: &str,
) -> Result<CommitRequest, StoreError> {
    // Strip U+0000 so a malformed authorizer/error string never trips
    // `InvalidWrite::NulCharacter` when persisting `error.message`.
    let sanitized = message.replace('\0', "");
    let mut err_obj = Object::builder();
    err_obj.insert("message", Value::from(sanitized));
    let mut set_obj = Object::builder();
    set_obj.insert("error", Value::Object(err_obj.build()));
    let mut patch_obj = Object::builder();
    patch_obj.insert("id", Value::from(release_doc_id(release)));
    patch_obj.insert("ifRevisionID", Value::from(release_rev.as_str()));
    patch_obj.insert("set", Value::Object(set_obj.build()));
    let mut mut_obj = Object::builder();
    mut_obj.insert("patch", Value::Object(patch_obj.build()));

    let mut items = Array::builder();
    items.push(Value::Object(mut_obj.build()));
    let batch = MutationBatch::decode(items.build()).map_err(|error| {
        tracing::error!(%error, "scheduler error patch failed to decode");
        StoreError::Invariant("scheduler error patch failed to decode")
    })?;
    Ok(CommitRequest {
        txn,
        author: Author::new("system"),
        body: CommitBody::Mutations(batch),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: ApiVersion::Experimental,
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    })
}

/// Releases the lease after a transient failure recording `error.message` on a
/// terminal failure, capping `attempts` strictly below `max_attempts` so the
/// next tick retries recording `error.message` instead of leaving the release
/// parked without an error.
async fn release_claim_for_error_retry(
    pool: &CommitPool,
    ds: i32,
    release_id: &ReleaseId,
    release_rev: &Rev,
    max_attempts: u32,
) -> Result<(), StoreError> {
    let cap = attempts_i32(max_attempts.saturating_sub(1))?;
    let mut conn = pool.acquire().await?;
    sqlx::query!(
        "UPDATE public.release_schedules
            SET attempts = LEAST(attempts, $4),
                claimed_until = NULL
          WHERE dataset_id = $1 AND release_id = $2 AND release_rev = $3",
        ds,
        release_id.as_str(),
        release_rev.as_str(),
        cap,
    )
    .execute(&mut *conn)
    .await?;
    conn.keep();
    Ok(())
}
