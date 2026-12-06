//! Bounded scheduled-release worker tick (`run_release_scheduler_once`) and
//! background polling loop (`run_release_scheduler`, M5 Task R2).

use std::future::Future;
use std::sync::Arc;

use liberty_core::{
    ApiVersion, Clock as _, EvaluationMemory, KeyColumnBounds, ReleaseId, ReleaseLimits, Rev,
    Timestamp, TransactionId,
};
use liberty_mutate::{ArrayKeys, ReleaseAction, ReleaseError};

use super::claim::{ClaimedSchedule, claim_due};
use super::failure::{RecordErrorOutcome, fail_terminal};
use super::port::{PublishAuthorization, ReleaseSchedulerReport, ScheduledPublishAuthorizer};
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
pub async fn run_release_scheduler_once(
    store: &Store,
    limits: ReleaseLimits,
    authorizer: &dyn ScheduledPublishAuthorizer,
    now: Timestamp,
) -> Result<ReleaseSchedulerReport, StoreError> {
    let batch_limit = limits.claim_batch_limit;
    let jobs = claim_due(
        &store.writer.write_pool,
        now,
        limits.claim_ttl,
        limits.max_attempts,
        batch_limit,
    )
    .await?;
    let claimed = jobs.len();
    let mut report = ReleaseSchedulerReport {
        claimed: u64::try_from(claimed).map_err(|error| {
            tracing::error!(%error, "claimed count overflows u64");
            StoreError::Invariant("claimed count overflows u64")
        })?,
        has_more: claimed >= batch_limit as usize,
        ..ReleaseSchedulerReport::default()
    };
    for job in jobs {
        match process_job(store, limits, authorizer, &job).await? {
            JobOutcome::Published => report.published += 1,
            JobOutcome::Failed => report.failed += 1,
            JobOutcome::Cleaned => report.cleaned += 1,
        }
    }
    Ok(report)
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

async fn process_job(
    store: &Store,
    limits: ReleaseLimits,
    authorizer: &dyn ScheduledPublishAuthorizer,
    job: &ClaimedSchedule,
) -> Result<JobOutcome, StoreError> {
    match authorize_job(store, limits, authorizer, job).await? {
        Ok(grants) => commit_scheduled_publish(store, limits, job, grants).await,
        Err(outcome) => Ok(outcome),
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
            Ok(Err(if outcome == RecordErrorOutcome::Stale {
                JobOutcome::Cleaned
            } else {
                JobOutcome::Failed
            }))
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
    let txn = derived_scheduler_txn_id("sched", &job.release_id, &job.release_rev)?;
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

/// Derives a deterministic, idempotent [`TransactionId`] from
/// `(prefix, release_id, release_rev)` so retrying a scheduled publish
/// (`"sched"`) or terminal error patch (`"sched-err"`) after a crash hits
/// `TransactionExists` instead of re-applying or falsely detecting drift.
///
/// When the literal `<prefix>:<release>:<rev>` exceeds
/// [`KeyColumnBounds::MAX_TRANSACTION_ID_BYTES`], falls back to a 128-bit
/// two-seed FNV-1a digest (collision-resistant for bounded internal
/// idempotency keys without introducing a new store dependency).
pub(super) fn derived_scheduler_txn_id(
    prefix: &str,
    release: &ReleaseId,
    rev: &Rev,
) -> Result<TransactionId, StoreError> {
    let candidate = format!("{prefix}:{release}:{rev}");
    let text = if candidate.len() <= KeyColumnBounds::MAX_TRANSACTION_ID_BYTES {
        candidate
    } else {
        let (h1, h2) = fnv1a_128(release.as_str(), rev.as_str());
        format!("{prefix}:{h1:016x}{h2:016x}")
    };
    text.parse().map_err(|error| {
        tracing::error!(%error, "derived scheduler transaction id failed validation");
        StoreError::Invariant("derived scheduler transaction id failed validation")
    })
}

fn fnv1a_128(a: &str, b: &str) -> (u64, u64) {
    const OFFSET_1: u64 = 0xcbf2_9ce4_8422_2325;
    const OFFSET_2: u64 = 0x8422_2325_cbf2_9ce4;
    const PRIME: u64 = 0x0100_0000_01b3;
    let hash = |mut h: u64, sep: u8| {
        for byte in a.as_bytes().iter().chain(&[sep]).chain(b.as_bytes()) {
            h ^= u64::from(*byte);
            h = h.wrapping_mul(PRIME);
        }
        h
    };
    (hash(OFFSET_1, 0), hash(OFFSET_2, 0xff))
}
