//! Bounded scheduled-release worker tick (`run_release_scheduler_once`) and
//! background polling loop (`run_release_scheduler`, M5 Task R2).

use std::future::Future;
use std::sync::Arc;

use liberty_core::{ApiVersion, Clock as _, EvaluationMemory, ReleaseLimits, Timestamp};
use liberty_mutate::{ArrayKeys, ReleaseAction, ReleaseError};

use super::claim::{ClaimedSchedule, claim_due, refund_attempt};
use super::failure::{RecordErrorOutcome, fail_terminal};
use super::port::{PublishAuthorization, ReleaseSchedulerReport, ScheduledPublishAuthorizer};
use super::txn_id::derived_txn_id;
use crate::clock::{SystemClock, poll_until_shutdown};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::release::schedule::delete_schedule_if_rev;
use crate::store::Store;
use crate::write::{
    Author, CommitBody, CommitError, CommitMode, CommitRequest, ReleaseBatch, WriteGrants,
};

enum JobOutcome {
    Published,
    Failed,
    Cleaned,
}

/// Runs one bounded scheduled-release scheduler pass at `now`: claims up to
/// [`ReleaseLimits::claim_batch_limit`] due rows via `FOR UPDATE SKIP LOCKED`,
/// re-checks `scheduled_by` grants through `authorizer`, publishes each release
/// through `Store::commit` with a deterministic idempotent transaction id, and
/// records `error.message` on terminal failures.
///
/// Every claimed job runs: one the store fails gives its attempt back, and
/// the first such error is returned once the batch is done.
pub async fn run_release_scheduler_once(
    store: &Store,
    limits: ReleaseLimits,
    authorizer: &dyn ScheduledPublishAuthorizer,
    now: Timestamp,
) -> Result<ReleaseSchedulerReport, StoreError> {
    let batch_limit = limits.claim_batch_limit;
    let jobs = claim_due(&store.writer.write_pool, now, limits.claim_ttl, batch_limit).await?;
    let claimed = jobs.len();
    let mut report = ReleaseSchedulerReport {
        claimed: u64::try_from(claimed).map_err(|error| {
            tracing::error!(%error, "claimed count overflows u64");
            StoreError::Invariant("claimed count overflows u64")
        })?,
        has_more: claimed >= batch_limit as usize,
        ..ReleaseSchedulerReport::default()
    };
    let mut failed = None;
    for job in jobs {
        match process_job(store, limits, authorizer, &job).await {
            Ok(JobOutcome::Published) => report.published += 1,
            Ok(JobOutcome::Failed) => report.failed += 1,
            Ok(JobOutcome::Cleaned) => report.cleaned += 1,
            Err(error) => {
                tracing::error!(
                    dataset = job.dataset.id,
                    release = %job.release_id,
                    %error,
                    "scheduled release could not be processed; it is tried again"
                );
                refund(store, &job).await;
                failed.get_or_insert(error);
            }
        }
    }
    failed.map_or(Ok(report), Err)
}

/// Runs the scheduled content release publisher until `shutdown` completes.
///
/// # Error contract
///
/// Any [`StoreError`] from claiming or publishing propagates immediately so the
/// server's background supervisor can log and restart with backoff.
pub async fn run_release_scheduler(
    store: Store,
    limits: ReleaseLimits,
    authorizer: Arc<dyn ScheduledPublishAuthorizer>,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), StoreError> {
    poll_until_shutdown(limits.scheduler_period, shutdown, || async {
        let now = SystemClock.timestamp()?;
        Ok(
            run_release_scheduler_once(&store, limits, authorizer.as_ref(), now)
                .await?
                .has_more,
        )
    })
    .await
}

/// Best effort: a refund that fails too leaves the attempt spent, and the
/// schedule still ends in a recorded error rather than nowhere.
async fn refund(store: &Store, job: &ClaimedSchedule) {
    if let Err(error) = refund_attempt(&store.writer.write_pool, job).await {
        tracing::warn!(
            dataset = job.dataset.id,
            release = %job.release_id,
            %error,
            "a scheduled release's attempt could not be given back"
        );
    }
}

async fn process_job(
    store: &Store,
    limits: ReleaseLimits,
    authorizer: &dyn ScheduledPublishAuthorizer,
    job: &ClaimedSchedule,
) -> Result<JobOutcome, StoreError> {
    if job.attempts > limits.max_attempts {
        // Its worker died before it could record why.
        let message = format!(
            "The scheduled publish did not finish in {} attempts.",
            limits.max_attempts
        );
        return Ok(terminal_outcome(
            fail_terminal(store, limits, job, &message).await?,
        ));
    }
    match authorize_job(store, limits, authorizer, job).await? {
        Ok(grants) => commit_scheduled_publish(store, limits, job, grants).await,
        Err(outcome) => Ok(outcome),
    }
}

/// How a job whose failure was to be recorded ended.
fn terminal_outcome(recorded: RecordErrorOutcome) -> JobOutcome {
    match recorded {
        RecordErrorOutcome::Stale => JobOutcome::Cleaned,
        RecordErrorOutcome::Recorded | RecordErrorOutcome::TransientFailure => JobOutcome::Failed,
    }
}

/// Re-checks `scheduled_by`'s grants right before publishing (M5 plan Q9):
/// returns `Ok(Ok(grants))` to proceed, `Ok(Err(outcome))` on denial/retryable
/// grant lookup error, or `Err(StoreError)` on fatal store error.
async fn authorize_job(
    store: &Store,
    limits: ReleaseLimits,
    authorizer: &dyn ScheduledPublishAuthorizer,
    job: &ClaimedSchedule,
) -> Result<Result<WriteGrants, JobOutcome>, StoreError> {
    match authorizer
        .authorize(&job.dataset, &job.release_id, &job.scheduled_by)
        .await
    {
        Ok(PublishAuthorization::Allowed(grants)) => Ok(Ok(grants)),
        Ok(PublishAuthorization::Denied { reason }) => {
            tracing::warn!(
                dataset = job.dataset.id,
                release = %job.release_id,
                scheduled_by = %job.scheduled_by,
                %reason,
                "scheduled release publish denied by runtime grant check; failing terminally"
            );
            let outcome = fail_terminal(store, limits, job, &reason).await?;
            Ok(Err(terminal_outcome(outcome)))
        }
        Err(error) => {
            tracing::warn!(
                dataset = job.dataset.id,
                release = %job.release_id,
                attempts = job.attempts,
                error.type = %error.error_type(),
                %error,
                "scheduled release grant check errored"
            );
            if job.attempts >= limits.max_attempts {
                let outcome = fail_terminal(store, limits, job, &error.to_string()).await?;
                if outcome == RecordErrorOutcome::Stale {
                    return Ok(Err(JobOutcome::Cleaned));
                }
            }
            Ok(Err(JobOutcome::Failed))
        }
    }
}

async fn commit_scheduled_publish(
    store: &Store,
    limits: ReleaseLimits,
    job: &ClaimedSchedule,
    write_grants: WriteGrants,
) -> Result<JobOutcome, StoreError> {
    let req = build_publish_request(job, write_grants)?;
    match store.commit(&job.dataset, req).await {
        Ok(_) => Ok(JobOutcome::Published),
        Err(CommitError::TransactionExists) => {
            delete_schedule_if_rev(
                &store.writer.write_pool,
                job.dataset.id,
                &job.release_id,
                &job.release_rev,
            )
            .await?;
            Ok(JobOutcome::Published)
        }
        Err(error) if is_stale_release(&error) => {
            delete_schedule_if_rev(
                &store.writer.write_pool,
                job.dataset.id,
                &job.release_id,
                &job.release_rev,
            )
            .await?;
            Ok(JobOutcome::Cleaned)
        }
        Err(error @ CommitError::SequencingHalted) => {
            // The dataset refuses every commit until an operator repairs it.
            tracing::warn!(
                dataset = job.dataset.id,
                release = %job.release_id,
                %error,
                "scheduled release waits for its dataset"
            );
            refund(store, job).await;
            Ok(JobOutcome::Failed)
        }
        Err(error) => {
            let terminal = !is_retryable(&error) || job.attempts >= limits.max_attempts;
            tracing::warn!(
                dataset = job.dataset.id,
                release = %job.release_id,
                attempts = job.attempts,
                terminal,
                %error,
                "scheduled release publish failed"
            );
            if terminal {
                let outcome = fail_terminal(store, limits, job, &error.to_string()).await?;
                if outcome == RecordErrorOutcome::Stale {
                    return Ok(JobOutcome::Cleaned);
                }
            }
            Ok(JobOutcome::Failed)
        }
    }
}

fn build_publish_request(
    job: &ClaimedSchedule,
    write_grants: WriteGrants,
) -> Result<CommitRequest, StoreError> {
    let txn = derived_txn_id("sched", &job.release_id, &job.release_rev)?;
    Ok(CommitRequest {
        txn,
        author: Author::new(&job.scheduled_by),
        body: CommitBody::Release(ReleaseBatch::new(vec![ReleaseAction::Publish {
            release: job.release_id.clone(),
            if_revision: Some(job.release_rev.clone()),
        }])),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: ApiVersion::Experimental,
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants,
        selection_access: ReadAccess::All,
    })
}

fn is_stale_release(error: &CommitError) -> bool {
    matches!(
        error,
        CommitError::Release { kind, .. }
            if matches!(
                **kind,
                ReleaseError::NotFound { .. }
                    | ReleaseError::RevisionMismatch { .. }
                    | ReleaseError::InvalidTransition { .. }
            )
    )
}

fn is_retryable(error: &CommitError) -> bool {
    matches!(
        error,
        CommitError::Conflict | CommitError::OutcomeUnknown | CommitError::Store(_)
    )
}
