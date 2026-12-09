//! Typed error outcomes for Studio live presence operations.

/// Why a presence operation was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum PresenceError {
    /// The socket already holds the maximum allowed subscriptions.
    #[error("too many presence subscriptions (max {max})")]
    TooManySubscriptions {
        /// Configured cap (`PresenceLimits::max_subscriptions_per_socket`).
        max: usize,
    },
    /// The socket already tracks the maximum allowed distinct session ids.
    #[error("too many presence sessions on one socket (max {max})")]
    TooManySessions {
        /// Configured cap (`PresenceLimits::max_sessions_per_socket`).
        max: usize,
    },
    /// An announce request carried more locations than allowed.
    #[error("too many presence locations: {count} exceeds max {max}")]
    TooManyLocations {
        /// Submitted count.
        count: usize,
        /// Configured cap (`PresenceLimits::max_locations`).
        max: usize,
    },
    /// A client session identifier exceeded the byte cap.
    #[error("presence session id too long: {len} bytes exceeds max {max}")]
    SessionIdTooLong {
        /// Submitted UTF-8 byte length.
        len: usize,
        /// Configured cap (`PresenceLimits::max_session_id_bytes`).
        max: usize,
    },
    /// Serialized presence event exceeds `max_event_bytes` (or PG NOTIFY limit).
    #[error("presence event too large: {bytes} bytes exceeds max {max}")]
    EventTooLarge {
        /// Serialized JSON byte length.
        bytes: usize,
        /// Configured cap (`PresenceLimits::max_event_bytes` or `PG_NOTIFY_MAX_BYTES`).
        max: usize,
    },
    /// Failed to serialize a presence event or envelope.
    #[error("serializing presence event: {0}")]
    Serialize(#[from] serde_json::Error),
    /// Cross-node transport failed to publish an event.
    #[error("presence transport publish failed: {0}")]
    Transport(String),
}
