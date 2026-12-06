//! Authorization port and run report types for the scheduled-release publisher
//! (M5 Task R2, plan Q9).

use std::future::Future;
use std::pin::Pin;

use liberty_core::ReleaseId;

use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::write::WriteGrants;

/// Outcome of re-checking `scheduled_by`'s permissions at scheduled publish time
/// (M5 plan Q9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishAuthorization {
    /// The scheduler may publish the release on behalf of `scheduled_by`,
    /// enforcing these compiled [`WriteGrants`] atomically on every planned
    /// document write.
    Allowed(WriteGrants),
    /// `scheduled_by` is not permitted to publish the release.
    ///
    /// Per M5 plan Q9 ("a lost grant fails the publish and records
    /// `error.message` on the release") and Review Focus #6 ("never retried
    /// forever silently"), grant denial is **immediately terminal** on the
    /// first attempt: the scheduler writes `reason` into
    /// `_.releases.<id>.error.message` and parks the schedule row rather than
    /// retrying `max_attempts` times. (Transient infrastructure errors from
    /// [`ScheduledPublishAuthorizer::authorize`] returning `Err(StoreError)`
    /// remain retryable up to `max_attempts`.)
    Denied {
        /// Human-readable reason recorded on the release document.
        reason: String,
    },
}

/// Port for re-checking `scheduled_by`'s grants right before a scheduled
/// release publishes (M5 plan Q9; G2b plugs compiled role grants in here).
pub trait ScheduledPublishAuthorizer: Send + Sync {
    /// Checks whether `scheduled_by` may still publish `release` in `dataset`.
    fn authorize<'a>(
        &'a self,
        dataset: &'a DatasetHandle,
        release: &'a ReleaseId,
        scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>>;
}

/// Default [`ScheduledPublishAuthorizer`] allowing all scheduled publishes
/// until G2b wires compiled role grant evaluation.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllScheduledPublish;

impl ScheduledPublishAuthorizer for AllowAllScheduledPublish {
    fn authorize<'a>(
        &'a self,
        _dataset: &'a DatasetHandle,
        _release: &'a ReleaseId,
        _scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        Box::pin(std::future::ready(Ok(PublishAuthorization::Allowed(
            WriteGrants::allow_all(),
        ))))
    }
}

/// Summary of one bounded release scheduler pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReleaseSchedulerReport {
    /// Due scheduled releases claimed in this pass.
    pub claimed: u64,
    /// Scheduled releases published in this pass.
    pub published: u64,
    /// Scheduled releases whose publish attempt failed.
    pub failed: u64,
    /// Stale schedule rows removed because the release was already published,
    /// unscheduled, or deleted.
    pub cleaned: u64,
    /// Whether another full batch may be immediately due.
    pub has_more: bool,
}
