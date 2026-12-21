//! The delivery worker ([`WebhookDelivery`]): claims due messages (the
//! head of each hook's queue only, leased: one request in flight per hook,
//! so a hook receives its messages in order), sends each once through the
//! [`Transport`], records the attempt and moves the message on by the
//! [`RetryPolicy`]. At most `in_flight` requests at once per node, carried
//! from pass to pass: a pass fills the free slots and ends when a request
//! does, so a receiver that never answers holds its own slot and nobody
//! else's. Shutdown waits for the requests in flight (each bounded by the
//! request timeout). Once per poll a pass also cancels the messages of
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

use liberty_core::{Clock, WebhookLimits};
use liberty_manage::webhook::{HookProfile, NetworkPolicy, Outcome, RetryPolicy, stored_policy};
use liberty_store::{AttemptRecord, ClaimedMessage, NextState, WebhookOutbox};
use tokio::task::JoinSet;

use super::super::{PeriodicTask, TickOutcome, WorkerKind, WorkerMetrics};
use super::failures::{DeliveryError, Failures};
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
    /// The requests in flight, at most `limits.in_flight`.
    attempts: JoinSet<Result<(), DeliveryError>>,
    /// When the queue is swept next (canceled, pruned).
    sweep_at: Instant,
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
            attempts: JoinSet::new(),
            sweep_at: Instant::now(),
        }
    }

    /// Cancels and prunes, once per poll however often passes run.
    async fn sweep(&mut self) -> Result<(), DeliveryError> {
        if Instant::now() < self.sweep_at {
            return Ok(());
        }
        self.outbox.cancel_inactive().await?;
        let limits = &self.limits;
        self.outbox
            .prune(limits.retention, limits.prune_batch)
            .await?;
        self.sweep_at = Instant::now() + limits.poll;
        Ok(())
    }

    /// Claims a due message for each free slot and starts its attempt;
    /// whether it claimed any. A message that cannot be prepared never
    /// keeps the others from starting.
    async fn fill(&mut self, failures: &mut Failures) -> Result<bool, DeliveryError> {
        let Ok(in_flight) = u32::try_from(self.attempts.len()) else {
            return Ok(false);
        };
        let free = self.limits.in_flight.saturating_sub(in_flight);
        if free == 0 {
            return Ok(false);
        }
        // Read before claiming: a pass that fails here holds no lease.
        let policy = stored_policy(self.outbox.allowed_networks().await?)?;
        let lease = self.limits.lease;
        let claimed = self.outbox.claim(&self.token, free, lease).await?;
        if claimed.is_empty() {
            return Ok(false);
        }
        let shared = Arc::new(Shared {
            outbox: self.outbox.clone(),
            transport: self.transport.clone(),
            policy,
            retry: self.retry,
            clock: Arc::clone(&self.clock),
            token: self.token.clone(),
            metrics: self.metrics.clone(),
        });
        for message in claimed {
            match self.prepare(message).await {
                Ok(Some(ready)) => {
                    self.attempts.spawn(attempt(ready, Arc::clone(&shared)));
                }
                Ok(None) => {}
                Err(error) => failures.push(error),
            }
        }
        Ok(true)
    }

    /// Waits until an attempt ends, at most one poll (a message may have
    /// come due for a free slot), and takes every one that has.
    async fn reap(&mut self, failures: &mut Failures) {
        let ended = tokio::select! {
            ended = self.attempts.join_next() => ended,
            () = tokio::time::sleep(self.limits.poll) => None,
        };
        let more = std::iter::from_fn(|| self.attempts.try_join_next());
        ended
            .into_iter()
            .chain(more)
            .for_each(|e| failures.joined(e));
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

/// What the attempts one pass starts share.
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
        let mut failures = Failures::default();
        self.sweep().await?;
        let claimed = self.fill(&mut failures).await?;
        let working = !self.attempts.is_empty();
        if working {
            self.reap(&mut failures).await;
        }
        match failures.first {
            Some(error) => Err(error),
            None if claimed || working => Ok(TickOutcome::MoreWork),
            None => Ok(TickOutcome::Idle),
        }
    }

    async fn drain(&mut self) -> Result<(), DeliveryError> {
        let mut failures = Failures::default();
        while let Some(ended) = self.attempts.join_next().await {
            failures.joined(ended);
        }
        failures.first.map_or(Ok(()), Err)
    }
}
