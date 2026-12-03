//! [`ReleaseLimits`]: content release caps and scheduled-publish worker
//! cadence (M5, plan Q10).

use std::time::Duration;

/// Budgets of content releases and their scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReleaseLimits {
    /// Maximum active/scheduled releases per dataset (`None` = unlimited,
    /// plan Q10). When exceeded, release create answers
    /// `releaseLimitExceededError`.
    pub max_releases_per_dataset: Option<u32>,
    /// Maximum document versions a single release may hold and publish in
    /// one atomic commit.
    pub max_versions_per_release: u32,
    /// How often the release scheduler polls for due scheduled releases.
    pub scheduler_period: Duration,
    /// Lease duration (`claimed_until`) a scheduler node takes when claiming
    /// a due release row (`FOR UPDATE SKIP LOCKED`).
    pub claim_ttl: Duration,
    /// Maximum publish attempts before the scheduler stops retrying and
    /// records `error.message` on the release document.
    pub max_attempts: u32,
    /// Maximum due schedule rows claimed per scheduler tick. (A release
    /// commit's retries and their pause are the write path's:
    /// `WriteLimits::commit_retries`, `WriteLimits::commit_retry_pause`.)
    pub claim_batch_limit: u32,
}

impl ReleaseLimits {
    /// The defaults (`Limits::DEFAULT.releases`).
    pub const DEFAULT: Self = Self {
        max_releases_per_dataset: None,
        max_versions_per_release: 10_000,
        scheduler_period: Duration::from_secs(1),
        claim_ttl: Duration::from_secs(60),
        max_attempts: 5,
        claim_batch_limit: 32,
    };
}
