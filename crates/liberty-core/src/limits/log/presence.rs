//! [`PresenceLimits`]: Studio live presence (`/socket/{dataset}`) budgets:
//! WebSocket framing, PG `NOTIFY` payload cap, per-subscriber queue, rate
//! limiting, and connection timeouts.

use std::time::Duration;

/// Operational budgets for Studio live presence (`/{version}/socket/{dataset}`).
///
/// Every budget lives here once (`Limits::DEFAULT.presence`): `liberty-listen`
/// enforces the hub and cross-node payload bounds, and `liberty-api` enforces
/// WebSocket framing, authentication timeout, keep-alives, and rate limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresenceLimits {
    /// Maximum incoming WebSocket frame and message size in bytes.
    pub max_frame_bytes: usize,
    /// Maximum serialized JSON byte length of a single presence event.
    ///
    /// Strictly below Postgres's 8000-byte `NOTIFY` payload limit
    /// ([`Self::PG_NOTIFY_MAX_BYTES`]) with headroom for the cross-node
    /// routing envelope ([`Self::ENVELOPE_OVERHEAD_BYTES`]).
    pub max_event_bytes: usize,
    /// Maximum locations accepted in a single `presence_announce` request.
    pub max_locations: usize,
    /// Maximum UTF-8 byte length of a client presence `sessionId`/`session`.
    pub max_session_id_bytes: usize,
    /// Maximum distinct presence session ids tracked per WebSocket for
    /// automatic `disconnect` broadcast on close.
    pub max_sessions_per_socket: usize,
    /// Maximum concurrent `presence_subscribe` subscriptions per WebSocket.
    pub max_subscriptions_per_socket: usize,
    /// Bounded per-subscriber event queue capacity; a subscriber that falls
    /// further behind is cut off cleanly rather than buffering without bound.
    pub subscriber_queue: usize,
    /// Burst capacity for `presence_announce` / `presence_rollcall` per socket.
    pub announce_burst: u32,
    /// Sustained `presence_announce` / `presence_rollcall` requests per second
    /// per socket (Studio batches announcements at 200 ms = 5/s).
    pub announce_per_second: u32,
    /// Maximum time an unauthenticated WebSocket may remain open before
    /// completing the `authorization` RPC.
    pub auth_timeout: Duration,
    /// Maximum concurrent unauthenticated presence WebSocket connections
    /// awaiting the in-band `authorization` RPC (isolated from `ListenerSlot`s
    /// so anonymous upgrades cannot exhaust authenticated listener capacity).
    pub max_pending_auth: usize,
    /// Interval between Bifur heartbeat (`"♥"`) / WebSocket ping messages.
    pub ping_interval: Duration,
    /// Maximum idle time with no incoming client frame or pong before closing
    /// a dead WebSocket peer.
    pub idle_timeout: Duration,
}

impl PresenceLimits {
    /// PostgreSQL's hard `NOTIFY` payload limit in bytes.
    pub const PG_NOTIFY_MAX_BYTES: usize = 8_000;

    /// Headroom reserved for the cross-node `NOTIFY` envelope
    /// (`node_id`, `project`, `dataset`, and JSON keys).
    pub const ENVELOPE_OVERHEAD_BYTES: usize = 512;

    /// Largest allowed `max_event_bytes` so every event fits in one `NOTIFY`.
    pub const MAX_EVENT_BYTES_CEILING: usize =
        Self::PG_NOTIFY_MAX_BYTES - Self::ENVELOPE_OVERHEAD_BYTES;

    /// The defaults (`Limits::DEFAULT.presence`).
    pub const DEFAULT: Self = Self {
        max_frame_bytes: 64 << 10,
        max_event_bytes: 7_168,
        max_locations: 64,
        max_session_id_bytes: 128,
        max_sessions_per_socket: 16,
        max_subscriptions_per_socket: 8,
        subscriber_queue: 64,
        announce_burst: 30,
        announce_per_second: 10,
        auth_timeout: Duration::from_secs(10),
        max_pending_auth: 64,
        ping_interval: Duration::from_secs(20),
        idle_timeout: Duration::from_secs(60),
    };

    /// Checks every cross-field rule on these presence budgets.
    pub fn check(&self) -> Result<(), PresenceLimitsError> {
        if self.max_event_bytes > Self::MAX_EVENT_BYTES_CEILING {
            return Err(PresenceLimitsError::EventOverNotifyCap {
                bytes: self.max_event_bytes,
                ceiling: Self::MAX_EVENT_BYTES_CEILING,
            });
        }
        if self.idle_timeout <= self.ping_interval {
            return Err(PresenceLimitsError::IdleWithinPing {
                idle: self.idle_timeout,
                ping: self.ping_interval,
            });
        }
        for (field, value) in [
            ("subscriber_queue", self.subscriber_queue),
            (
                "max_subscriptions_per_socket",
                self.max_subscriptions_per_socket,
            ),
            ("announce_burst", self.announce_burst as usize),
            ("announce_per_second", self.announce_per_second as usize),
            ("max_pending_auth", self.max_pending_auth),
        ] {
            if value == 0 {
                return Err(PresenceLimitsError::ZeroCap { field });
            }
        }
        Ok(())
    }
}

/// A rule broken by [`PresenceLimits`] ([`PresenceLimits::check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PresenceLimitsError {
    /// A presence event larger than `MAX_EVENT_BYTES_CEILING` would exceed
    /// PostgreSQL's 8000-byte `NOTIFY` payload limit once wrapped in the
    /// cross-node envelope.
    #[error(
        "presence.max_event_bytes ({bytes}) must be at most {ceiling} so events fit inside \
         PostgreSQL's 8000-byte NOTIFY payload"
    )]
    EventOverNotifyCap {
        /// `presence.max_event_bytes`.
        bytes: usize,
        /// [`PresenceLimits::MAX_EVENT_BYTES_CEILING`].
        ceiling: usize,
    },
    /// A healthy presence WebSocket receives heartbeats every `ping_interval`;
    /// an `idle_timeout` no longer than that would drop idle clients.
    #[error(
        "presence.idle_timeout ({idle:?}) must be longer than presence.ping_interval ({ping:?})"
    )]
    IdleWithinPing {
        /// `presence.idle_timeout`.
        idle: Duration,
        /// `presence.ping_interval`.
        ping: Duration,
    },
    /// A required presence operational cap is zero.
    #[error("presence.{field} is 0, which disables live presence: set it to at least 1")]
    ZeroCap {
        /// The zeroed field name.
        field: &'static str,
    },
}
