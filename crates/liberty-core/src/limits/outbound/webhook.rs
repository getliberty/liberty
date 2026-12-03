//! [`WebhookLimits`]: the budgets of webhook delivery (decision
//! `2026-12-17-webhook-delivery`): one request, its retries, the response
//! kept of it, and the worker's batches. Its defaults:
//! [`WebhookLimits::DEFAULT`].

use std::time::Duration;

/// Budgets of webhook delivery. The request timeout and the retry policy
/// are Sanity's documented ones; the batch sizes
/// and the retention are Liberty's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WebhookLimits {
    /// How long one attempt may take, from resolving the host to the last
    /// byte of the response read; past it the attempt is a timeout.
    pub request_timeout: Duration,
    /// How many times a retryable failure (429, 5xx, network, timeout) is
    /// retried before the message fails for good.
    pub retries: u32,
    /// The wait before each retry.
    pub retry_delay: Duration,
    /// The most bytes of a response body an attempt keeps (`resultBody`);
    /// the rest is not read.
    pub response_body_bytes: usize,
    /// The largest payload a message may carry; a larger projection fails
    /// the message when it is enqueued.
    pub max_payload_bytes: u64,
    /// How long a claimed message stays leased to its worker: longer than
    /// one attempt, so only a worker that died loses it.
    pub lease: Duration,
    /// How often an idle worker looks for new transactions and due
    /// messages.
    pub poll: Duration,
    /// The most sequenced transactions one enqueue pass reads per dataset.
    pub transactions_per_pass: u32,
    /// The most datasets one enqueue pass visits.
    pub datasets_per_pass: u32,
    /// The most messages one node sends at once (each to a different hook).
    pub in_flight: u32,
    /// How far back a new cursor looks for transactions committed after
    /// its hooks were created (the worker notices a new hook within
    /// [`poll`](Self::poll), so this only bounds the scan).
    pub cursor_lookback: Duration,
    /// How long finished messages and their attempts are kept.
    pub retention: Duration,
    /// The most finished messages one pass deletes.
    pub prune_batch: u32,
    /// The most opened hooks (rule compiled, signer keyed) a worker keeps;
    /// past it the cache starts over.
    pub cached_hooks: usize,
    /// How long one hook's rule (its filter, then its projection) may run
    /// on one change, compiling included; past it the message fails. Rules
    /// otherwise run under the process's query limits, as listeners do.
    pub rule_timeout: Duration,
}

impl WebhookLimits {
    /// The defaults (`Limits::DEFAULT.webhooks`): 30 s per attempt, two
    /// retries 30 s apart, 1 KiB of response body, 1 MiB payloads.
    pub const DEFAULT: Self = Self {
        request_timeout: Duration::from_secs(30),
        retries: 2,
        retry_delay: Duration::from_secs(30),
        response_body_bytes: 1024,
        max_payload_bytes: 1 << 20,
        lease: Duration::from_secs(120),
        poll: Duration::from_secs(1),
        transactions_per_pass: 64,
        datasets_per_pass: 64,
        in_flight: 16,
        cursor_lookback: Duration::from_mins(10),
        retention: Duration::from_hours(24 * 30),
        prune_batch: 1000,
        cached_hooks: 1024,
        rule_timeout: Duration::from_secs(2),
    };
}
