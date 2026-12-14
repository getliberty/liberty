//! The delivery worker ([`WebhookDelivery`]): claims due messages (the
//! head of each hook's queue only, leased: one request in flight per hook,
//! so a hook receives its messages in order), sends each once through the
//! [`Transport`], records the attempt and moves the message on by the
//! [`RetryPolicy`]. At most `in_flight` requests at once per node; a pass
//! ends when its requests have, so shutdown waits for them (each bounded
//! by the request timeout). Each pass also cancels the messages of
//! disabled or deleted hooks and deletes finished messages past their
//! retention.
//!
//! Delivery is at least once: a node that dies mid-attempt loses its
//! lease, and the message is sent again with the same idempotency key.
//!
//! **Security and concurrency (human review):** the lease, the signature,
//! the network policy read per pass.

use std::sync::Arc;
use std::time::{Duration, Instant};

use liberty_core::{Clock, ClockError, WebhookLimits};
use liberty_manage::webhook::{HookProfile, NetworkPolicy, Outcome, RetryPolicy, stored_policy};
use liberty_store::{AttemptRecord, ClaimedMessage, NextState, StoreError, WebhookOutbox};
use tokio::task::JoinSet;

use super::super::{PeriodicTask, TickOutcome, WorkerKind, WorkerMetrics};
use super::profiles::{Profiles, unopened};
use super::request;
use super::transport::{Attempt, Transport};

/// The delivery worker.
pub(crate) struct WebhookDelivery {
    outbox: WebhookOutbox,
    profiles: Profiles,
    transport: Transport,
    limits: WebhookLimits,
    retry: RetryPolicy,
    clock: Arc<dyn Clock>,
    /// This worker's lease token.
    token: String,
    /// Records each attempt (`None`: metrics are not exported).
    metrics: Option<WorkerMetrics>,
}

/// Why a pass failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DeliveryError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Clock(#[from] ClockError),
    #[error("a webhook attempt task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// One claimed message, ready to send.
struct Ready {
    message: ClaimedMessage,
    hook: Arc<HookProfile>,
}

impl WebhookDelivery {
    pub(super) fn new(
        outbox: WebhookOutbox,
        profiles: Profiles,
        transport: Transport,
        limits: WebhookLimits,
        clock: Arc<dyn Clock>,
        metrics: Option<WorkerMetrics>,
    ) -> Self {
        Self {
            outbox,
            profiles,
            transport,
            retry: RetryPolicy::new(&limits),
            limits,
            clock,
            token: uuid::Uuid::now_v7().to_string(),
            metrics,
        }
    }

    /// The hook of `message`, opened; `None` when the message is settled
    /// without an attempt (its hook is gone, or does not open).
    async fn prepare(&mut self, message: ClaimedMessage) -> Result<Option<Ready>, DeliveryError> {
        let next = match self.outbox.hook(&message.webhook).await? {
            None => NextState::Canceled,
            Some(stored) => match self.profiles.open(&stored) {
                Ok(hook) => return Ok(Some(Ready { message, hook })),
                Err(error) => {
                    unopened(&message.webhook, &error);
                    NextState::Failed
                }
            },
        };
        self.outbox
            .finish(&message.id, &self.token, None, next)
            .await?;
        Ok(None)
    }
}

/// Sends `ready` once and records how it went.
async fn attempt(ready: Ready, shared: Arc<Shared>) -> Result<(), DeliveryError> {
    let Ready { message, hook } = ready;
    let started = Instant::now();
    let outcome = match request::request(&message, &hook, shared.clock.as_ref()) {
        Ok(request) => {
            let attempt = Attempt {
                url: &hook.config.url,
                method: hook.config.http_method,
                request,
                policy: &shared.policy,
            };
            shared.transport.send(attempt).await
        }
        Err(reason) => {
            tracing::error!(
                webhook = %hook.id,
                %reason,
                "a webhook request could not be built; its message fails"
            );
            settle(&shared, &message, None, NextState::Failed).await?;
            return Ok(());
        }
    };
    let next = shared.retry.next(&outcome, message.failure_count);
    let body = match &outcome {
        Outcome::Answered(response) => Some(String::from_utf8_lossy(&response.body).into_owned()),
        Outcome::Failed(_) => None,
    };
    let attempt_id = uuid::Uuid::now_v7().to_string();
    let record = AttemptRecord {
        id: &attempt_id,
        duration: started.elapsed(),
        result_code: outcome.status(),
        failure: outcome.failure_reason(),
        result_body: body.as_deref(),
    };
    if let Some(metrics) = &shared.metrics {
        let committed_at = message.transaction_time;
        metrics.webhook_attempt(record.duration, record.failure, next, committed_at);
    }
    if let Outcome::Failed(failure) = &outcome {
        tracing::debug!(webhook = %hook.id, %failure, "webhook attempt failed");
    }
    settle(&shared, &message, Some(record), next).await
}

/// Records the end of `message`'s attempt; a lost lease is logged.
async fn settle(
    shared: &Shared,
    message: &ClaimedMessage,
    record: Option<AttemptRecord<'_>>,
    next: NextState,
) -> Result<(), DeliveryError> {
    let settled = shared
        .outbox
        .finish(&message.id, &shared.token, record, next)
        .await?;
    if !settled {
        tracing::warn!(
            webhook = %message.webhook,
            "a webhook attempt outlived its lease; another worker owns the message"
        );
    }
    Ok(())
}

/// What every attempt of one pass shares.
struct Shared {
    outbox: WebhookOutbox,
    transport: Transport,
    policy: NetworkPolicy,
    retry: RetryPolicy,
    clock: Arc<dyn Clock>,
    token: String,
    metrics: Option<WorkerMetrics>,
}

impl PeriodicTask for WebhookDelivery {
    type Error = DeliveryError;

    fn kind(&self) -> WorkerKind {
        WorkerKind::WEBHOOK_DELIVERY
    }

    fn period(&self) -> Duration {
        self.limits.poll
    }

    async fn tick(&mut self) -> Result<TickOutcome, DeliveryError> {
        self.outbox.cancel_inactive().await?;
        let limits = &self.limits;
        self.outbox
            .prune(limits.retention, limits.prune_batch)
            .await?;
        // Read before claiming: a pass that fails here holds no lease.
        let policy = stored_policy(self.outbox.allowed_networks().await?)?;
        let claimed = self
            .outbox
            .claim(&self.token, limits.in_flight, limits.lease)
            .await?;
        if claimed.is_empty() {
            return Ok(TickOutcome::Idle);
        }
        let full = u64::try_from(claimed.len()).is_ok_and(|n| n >= u64::from(limits.in_flight));
        let shared = Arc::new(Shared {
            outbox: self.outbox.clone(),
            transport: self.transport.clone(),
            policy,
            retry: self.retry,
            clock: Arc::clone(&self.clock),
            token: self.token.clone(),
            metrics: self.metrics.clone(),
        });
        // A message that cannot be prepared never cuts the attempts already
        // in flight short: every one is awaited (dropping the set would
        // abort them mid-request, leaving their leases to expire).
        let mut attempts = JoinSet::new();
        let mut failed = None;
        for message in claimed {
            match self.prepare(message).await {
                Ok(Some(ready)) => {
                    attempts.spawn(attempt(ready, Arc::clone(&shared)));
                }
                Ok(None) => {}
                Err(error) => first_failure(&mut failed, error),
            }
        }
        while let Some(joined) = attempts.join_next().await {
            if let Err(error) = joined.map_err(DeliveryError::from).and_then(|done| done) {
                first_failure(&mut failed, error);
            }
        }
        match failed {
            Some(error) => Err(error),
            None if full => Ok(TickOutcome::MoreWork),
            None => Ok(TickOutcome::Idle),
        }
    }
}

/// Keeps the first failure of a pass, which ends it once every attempt is
/// done; any later one is logged here.
fn first_failure(failed: &mut Option<DeliveryError>, error: DeliveryError) {
    if failed.is_some() {
        tracing::error!(
            liberty.worker = %WorkerKind::WEBHOOK_DELIVERY,
            %error,
            "a webhook message could not be prepared or its attempt recorded"
        );
    } else {
        *failed = Some(error);
    }
}
