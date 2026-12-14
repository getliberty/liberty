//! Periodic worker that moves sealed webhook values off retiring keys
//! ([`Service::rewrap_batch`], decision `2026-12-18-key-registry-rewrap`;
//! human review: secrets).
//!
//! Rate-limited by construction: one bounded batch
//! (`ManagementLimits::KEY_REWRAP_BATCH` hooks) per [`BATCH_PERIOD`], never
//! back to back, so a rotation on a large instance never competes with
//! webhook delivery for the pool. The cursor (the last hook of the
//! previous batch) lives in memory only: the data is the job's state, so a
//! restart starts a fresh pass over what is still sealed under a retiring
//! key. After a pass that finds nothing more, the worker checks the
//! registry again only every [`IDLE_RECHECK`]. A value that does not open
//! is logged by hook id and reason (never its bytes) on every pass until
//! an operator fixes the key file or rewrites the hook.

use std::sync::Arc;
use std::time::Duration;

use liberty_core::WebhookId;
use liberty_manage::instance::Rewrapped;
use liberty_manage::{Error, Service};

use super::WorkerKind;
use super::periodic::{BatchPass, RateLimitedWorker};

/// The wait after a pass that found nothing left to re-wrap.
const IDLE_RECHECK: Duration = Duration::from_mins(1);

/// One pass of re-wrapping sealed values in bounded batches.
pub(super) struct KeyRewrapPass {
    service: Arc<Service>,
    /// Where the current pass resumes (`None`: from the start).
    after: Option<WebhookId>,
}

/// Supervised periodic worker re-wrapping sealed values in bounded batches.
pub(super) type KeyRewrapWorker = RateLimitedWorker<KeyRewrapPass>;

impl KeyRewrapWorker {
    pub(super) const fn for_service(service: Arc<Service>) -> Self {
        Self::new(KeyRewrapPass {
            service,
            after: None,
        })
    }
}

impl KeyRewrapPass {
    /// Records `done`, moves the cursor, and returns whether another batch remains.
    fn advance(&mut self, done: Rewrapped) -> bool {
        for skipped in &done.skipped {
            tracing::error!(
                liberty.worker = %WorkerKind::KEY_REWRAP,
                webhook = %skipped.webhook,
                value = skipped.value,
                reason = %skipped.reason,
                "sealed value does not open; it stays under its retiring key (check LIBERTY_KEY_FILE)"
            );
        }
        if done.rewrapped > 0 {
            tracing::info!(
                liberty.worker = %WorkerKind::KEY_REWRAP,
                rewrapped = done.rewrapped,
                active_key = ?done.active_key,
                more = done.more,
                "re-wrapped sealed values under the active key"
            );
        }
        self.after = if done.more { done.last } else { None };
        done.more
    }
}

impl BatchPass for KeyRewrapPass {
    type Error = Error;

    fn kind(&self) -> WorkerKind {
        WorkerKind::KEY_REWRAP
    }

    fn quiet_for(&self) -> Duration {
        IDLE_RECHECK
    }

    async fn run_batch(&mut self) -> Result<bool, Self::Error> {
        let done = self.service.rewrap_batch(self.after.as_ref()).await?;
        Ok(self.advance(done))
    }
}

#[cfg(test)]
mod tests;
