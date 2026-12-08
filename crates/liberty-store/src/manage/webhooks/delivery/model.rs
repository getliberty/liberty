//! The values the delivery tables hold, typed: a message's
//! [`MessageStatus`], an attempt's [`FailureReason`], and the hook a
//! worker delivers for ([`DeliveryHook`]: its row and sealed secret).

use std::fmt;

use super::super::WebhookRow;

/// Where a message is (`HookMessage.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageStatus {
    /// Waiting for its first attempt.
    Queued,
    /// An attempt is in flight.
    Sending,
    /// An attempt failed; it is retried.
    TransientFailure,
    /// Delivered.
    Success,
    /// Failed for good.
    Failure,
    /// Its hook was disabled or deleted before it was delivered.
    Canceled,
}

column_text!(
    MessageStatus,
    "webhook_messages.status",
    Queued = "queued",
    Sending = "sending",
    TransientFailure = "transientFailure",
    Success = "success",
    Failure = "failure",
    Canceled = "canceled"
);

/// Why an attempt failed (`DeliveryAttempt.failureReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureReason {
    /// The receiver answered a status other than 2xx.
    Http,
    /// No connection, or the connection broke.
    Network,
    /// The attempt took longer than its timeout.
    Timeout,
    /// Anything else (an address the network policy refuses).
    Other,
}

column_text!(
    FailureReason,
    "webhook_attempts.failure_reason",
    Http = "http",
    Network = "network",
    Timeout = "timeout",
    Other = "other"
);

/// A live hook as the delivery worker reads it: its row and its sealed
/// signing secret (no other statement reads the secret).
#[derive(Clone, PartialEq, Eq)]
pub struct DeliveryHook {
    /// The hook as stored.
    pub row: WebhookRow,
    /// The sealed signing secret; `None` for an unsigned hook.
    pub secret_sealed: Option<Vec<u8>>,
}

/// Never the secret, the URL or the headers.
impl fmt::Debug for DeliveryHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeliveryHook")
            .field("row", &self.row)
            .field("signed", &self.secret_sealed.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_reasons_round_trip() {
        for status in [
            MessageStatus::Queued,
            MessageStatus::Sending,
            MessageStatus::TransientFailure,
            MessageStatus::Success,
            MessageStatus::Failure,
            MessageStatus::Canceled,
        ] {
            let decoded = MessageStatus::decode(status.as_str().to_owned());
            assert_eq!(decoded.ok(), Some(status));
        }
        for reason in [
            FailureReason::Http,
            FailureReason::Network,
            FailureReason::Timeout,
            FailureReason::Other,
        ] {
            let decoded = FailureReason::decode(reason.as_str().to_owned());
            assert_eq!(decoded.ok(), Some(reason));
        }
        assert!(MessageStatus::decode("sent".to_owned()).is_err());
    }
}
