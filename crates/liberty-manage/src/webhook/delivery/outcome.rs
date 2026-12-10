//! How an attempt ended ([`Outcome`]) and what follows it
//! ([`RetryPolicy`]): a 2xx answer delivers;
//! 429, 5xx, network errors and timeouts are retried
//! `WebhookLimits::retries` times, `retry_delay` apart (core [`Backoff`],
//! constant, no jitter: the receiver's documented schedule); any other
//! status, and an address the network policy refuses, fails for good.

use liberty_core::{Backoff, WebhookLimits};
use liberty_store::{FailureReason, NextState};

use super::super::network::AddressClass;

/// A response: its status and the start of its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The status code.
    pub status: u16,
    /// At most `WebhookLimits::response_body_bytes` of the body.
    pub body: Vec<u8>,
}

/// Why no response arrived.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportFailure {
    /// Every address the host resolved to is refused by the network
    /// policy (a DNS answer that changed since the hook was saved is
    /// caught here).
    #[error("the host resolves to a {0:?} address, which webhooks may not reach")]
    Refused(AddressClass),
    /// The host has no address now.
    #[error("the host did not resolve: {0}")]
    Unresolvable(String),
    /// No connection to an allowed address.
    #[error("connect failed: {0}")]
    Connect(String),
    /// The TLS handshake failed.
    #[error("TLS failed: {0}")]
    Tls(String),
    /// The HTTP exchange broke.
    #[error("HTTP exchange failed: {0}")]
    Protocol(String),
    /// The attempt took longer than its timeout.
    #[error("timed out")]
    Timeout,
}

/// How one attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The receiver answered.
    Answered(Response),
    /// It did not.
    Failed(TransportFailure),
}

impl Outcome {
    /// Whether it delivered (a 2xx status).
    pub fn delivered(&self) -> bool {
        matches!(self, Self::Answered(response) if (200..300).contains(&response.status))
    }

    /// Why it failed (`failureReason`); `None` when it delivered.
    pub fn failure_reason(&self) -> Option<FailureReason> {
        match self {
            _ if self.delivered() => None,
            Self::Answered(_) => Some(FailureReason::Http),
            Self::Failed(TransportFailure::Timeout) => Some(FailureReason::Timeout),
            Self::Failed(TransportFailure::Refused(_)) => Some(FailureReason::Other),
            Self::Failed(
                TransportFailure::Unresolvable(_)
                | TransportFailure::Connect(_)
                | TransportFailure::Tls(_)
                | TransportFailure::Protocol(_),
            ) => Some(FailureReason::Network),
        }
    }

    /// Whether a failure is worth retrying: 429, 5xx, network and timeout.
    fn retryable(&self) -> bool {
        match self {
            Self::Answered(response) => response.status == 429 || response.status >= 500,
            Self::Failed(TransportFailure::Refused(_)) => false,
            Self::Failed(_) => true,
        }
    }

    /// The response's status, if one arrived.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Answered(response) => Some(response.status),
            Self::Failed(_) => None,
        }
    }
}

/// What follows a failed attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    retries: u32,
    backoff: Backoff,
}

impl RetryPolicy {
    /// `limits`' retries, each after `retry_delay`.
    pub const fn new(limits: &WebhookLimits) -> Self {
        Self {
            retries: limits.retries,
            backoff: Backoff::doubling(limits.retry_delay, limits.retry_delay).with_factor(1),
        }
    }

    /// Where a message goes after `outcome`, given the attempts that
    /// failed before it. O(failures) (at most `retries` steps).
    pub fn next(&self, outcome: &Outcome, failures_before: u32) -> NextState {
        if outcome.delivered() {
            return NextState::Delivered;
        }
        if !outcome.retryable() || failures_before >= self.retries {
            return NextState::Failed;
        }
        let mut schedule = self.backoff.retry();
        let mut delay = schedule.next_delay();
        for _ in 0..failures_before {
            delay = schedule.next_delay();
        }
        NextState::Retry(delay)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn answered(status: u16) -> Outcome {
        Outcome::Answered(Response {
            status,
            body: Vec::new(),
        })
    }

    #[test]
    fn two_retries_thirty_seconds_apart_then_failure() {
        let policy = RetryPolicy::new(&WebhookLimits::DEFAULT);
        let thirty = NextState::Retry(Duration::from_secs(30));
        assert_eq!(policy.next(&answered(500), 0), thirty);
        assert_eq!(policy.next(&answered(503), 1), thirty);
        assert_eq!(policy.next(&answered(500), 2), NextState::Failed);
        assert_eq!(policy.next(&answered(204), 2), NextState::Delivered);
    }

    #[test]
    fn retryable_statuses_and_failures() {
        let policy = RetryPolicy::new(&WebhookLimits::DEFAULT);
        let retried = |outcome: &Outcome| matches!(policy.next(outcome, 0), NextState::Retry(_));
        assert!(retried(&answered(429)));
        assert!(retried(&answered(500)));
        assert!(retried(&Outcome::Failed(TransportFailure::Timeout)));
        assert!(retried(&Outcome::Failed(TransportFailure::Connect(
            "refused".into()
        ))));
        assert!(!retried(&answered(404)));
        assert!(!retried(&answered(301)));
        assert!(!retried(&Outcome::Failed(TransportFailure::Refused(
            AddressClass::Loopback
        ))));
    }

    #[test]
    fn failure_reasons_follow_the_outcome() {
        assert_eq!(answered(200).failure_reason(), None);
        assert_eq!(answered(299).failure_reason(), None);
        assert_eq!(answered(300).failure_reason(), Some(FailureReason::Http));
        assert_eq!(answered(500).failure_reason(), Some(FailureReason::Http));
        let failed = |failure| Outcome::Failed(failure).failure_reason();
        assert_eq!(
            failed(TransportFailure::Timeout),
            Some(FailureReason::Timeout)
        );
        assert_eq!(
            failed(TransportFailure::Tls("x".into())),
            Some(FailureReason::Network)
        );
        assert_eq!(
            failed(TransportFailure::Refused(AddressClass::Private)),
            Some(FailureReason::Other)
        );
    }
}
