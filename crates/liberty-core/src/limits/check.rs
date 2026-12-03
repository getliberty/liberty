//! [`Limits::check`]: every rule between limit fields, in one place, run
//! once when a whole [`Limits`] is assembled (`liberty serve` at
//! startup), instead of inside whichever consumer happens to be built
//! (audit row `core/limits-checks-per-consumer`). It reports every broken
//! rule at once, each naming the fields to change, and hands back a
//! [`CheckedLimits`] that only it can make.
//!
//! Rules that need a fact outside `Limits` stay with that fact: one image
//! decode's peak (`liberty-assets` `ComputePool::new`, which needs
//! `liberty-image`), the pool's export slots (`liberty-api`
//! `PoolPartition`), the store's idle-in-transaction timeout against the
//! request timeout (`liberty-api` `AppStateBuilder::build`, which reads
//! the connected store) and the connection cap against the file
//! descriptors (`liberty-server`).

use std::time::Duration;

use super::{
    HttpLimits, Limits, McpRequestBelowSpec, PresenceLimitsError, StagingAgeBelowUploads,
    UploadMemoryBelowImageCap,
};

/// A [`Limits`] whose fields hold together: made only by
/// [`Limits::check`], so a consumer that takes one needs no check of its
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedLimits(Limits);

impl CheckedLimits {
    /// The limits.
    pub const fn get(&self) -> &Limits {
        &self.0
    }
}

impl std::ops::Deref for CheckedLimits {
    type Target = Limits;

    fn deref(&self) -> &Limits {
        &self.0
    }
}

/// Every rule a [`Limits`] breaks, in the order [`Limits::check`] runs
/// them (never empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsError {
    /// The broken rules.
    pub violations: Vec<LimitViolation>,
}

impl std::fmt::Display for LimitsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.violations.len();
        let rules = if count == 1 { "rule" } else { "rules" };
        write!(f, "the limits break {count} {rules}:")?;
        for violation in &self.violations {
            write!(f, "\n  - {violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for LimitsError {}

/// One rule between limit fields that a [`Limits`] breaks; each message
/// names the fields and what to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimitViolation {
    /// [`AssetLimits::check_upload_memory`](super::AssetLimits::check_upload_memory).
    #[error(transparent)]
    UploadMemory(#[from] UploadMemoryBelowImageCap),
    /// [`Limits::check_staging_age`].
    #[error(transparent)]
    StagingAge(#[from] StagingAgeBelowUploads),
    /// [`Limits::check_mcp_request`].
    #[error(transparent)]
    McpRequest(#[from] McpRequestBelowSpec),
    /// A healthy listener takes one heartbeat per `keep_alive`; a write
    /// stall no longer than that would drop it.
    #[error(
        "http.response_write_stall ({stall:?}) must be longer than the listener heartbeat, \
         http.keep_alive ({heartbeat:?}), or healthy listeners are dropped: raise the stall"
    )]
    WriteStallWithinHeartbeat {
        /// `http.response_write_stall`.
        stall: Duration,
        /// `http.keep_alive`.
        heartbeat: Duration,
    },
    /// hyper panics on a smaller HTTP/1 read buffer.
    #[error(
        "http.http1_max_buf_bytes ({bytes}) must be at least {minimum}, the smallest HTTP/1 read \
         buffer the server can use"
    )]
    Http1BufferBelowMinimum {
        /// `http.http1_max_buf_bytes`.
        bytes: usize,
        /// [`HttpLimits::MIN_HTTP1_BUFFER_BYTES`].
        minimum: usize,
    },
    /// Every connection would be closed at accept.
    #[error(
        "http.max_connections_per_peer is 0, so every connection would be closed: set it to at least 1"
    )]
    NoConnectionPerPeer,
    /// The network cap would bind before the address cap it contains.
    #[error(
        "http.max_connections_per_network ({per_network}) must be at least \
         http.max_connections_per_peer ({per_peer}): a network holds its addresses"
    )]
    NetworkBelowPeer {
        /// `http.max_connections_per_network`.
        per_network: usize,
        /// `http.max_connections_per_peer`.
        per_peer: usize,
    },
    /// Every store-slot request would be shed.
    #[error(
        "http.max_store_slot_requests_per_peer is 0, so every doc, project and settings request \
         would be refused: set it to at least 1"
    )]
    NoStoreSlotRequestPerPeer,
    /// Exports are enabled, so a per-peer cap of 0 would refuse every export.
    #[error(
        "http.max_exports_per_peer is 0 while http.max_concurrent_exports is enabled: \
         set it to at least 1, or disable exports with max_concurrent_exports = 0"
    )]
    NoExportPerPeer,
    /// One peer's export cap cannot exceed the global export cap.
    #[error(
        "http.max_exports_per_peer ({per_peer}) must not exceed http.max_concurrent_exports \
         ({global}): it is a share of the global export cap"
    )]
    ExportPerPeerAboveGlobal {
        /// `http.max_exports_per_peer`.
        per_peer: usize,
        /// `http.max_concurrent_exports`.
        global: usize,
    },
    /// One client's part of the request text memory cannot hold the
    /// largest request once parsed: such requests would always be 503.
    #[error(
        "http.body_memory_per_client ({per_client}) is below what the largest request text \
         ({text} bytes: the largest body limit plus a request head) costs once parsed \
         ({needed}): raise body_memory_per_client and body_memory to at least {needed}, or \
         lower the body limits"
    )]
    BodyShareBelowLargestRequest {
        /// `http.body_memory_per_client`.
        per_client: usize,
        /// [`Limits::largest_request_text`].
        text: usize,
        /// [`HttpLimits::body_memory_for`] of `text`.
        needed: usize,
    },
    /// The planned request text pool is larger than this target can
    /// address (`MemoryPlan::apply`).
    #[error(
        "the request text memory ({bytes} bytes) does not fit this build's address space: set \
         LIBERTY_BODY_MEMORY_BYTES below 4 GiB, or run a 64-bit build"
    )]
    BodyMemoryOverAddressSpace {
        /// The planned pool.
        bytes: u64,
        /// The failed conversion to `usize`.
        source: std::num::TryFromIntError,
    },
    /// One client's part is more than the whole pool.
    #[error(
        "http.body_memory_per_client ({per_client}) must not exceed http.body_memory \
         ({body_memory}): it is a part of it"
    )]
    BodyShareAbovePool {
        /// `http.body_memory_per_client`.
        per_client: usize,
        /// `http.body_memory`.
        body_memory: usize,
    },
    /// [`PresenceLimits::check`](super::PresenceLimits::check).
    #[error(transparent)]
    Presence(#[from] PresenceLimitsError),
}

impl Limits {
    /// Runs every rule between these limits' fields and returns them as
    /// [`CheckedLimits`], or every rule they break. `O(1)`: a fixed list of
    /// comparisons.
    pub fn check(self) -> Result<CheckedLimits, LimitsError> {
        let mut violations = Vec::new();
        let mut rule = |result: Result<(), LimitViolation>| {
            if let Err(violation) = result {
                violations.push(violation);
            }
        };
        rule(self.assets.check_upload_memory().map_err(Into::into));
        rule(self.check_staging_age().map_err(Into::into));
        rule(self.check_mcp_request().map_err(Into::into));
        rule(check_heartbeat(&self.http));
        rule(check_http1_buffer(&self.http));
        rule(check_connection_caps(&self.http));
        rule(check_store_slot_requests(&self.http));
        rule(check_export_caps(&self.http));
        rule(check_body_share(&self));
        rule(self.presence.check().map_err(Into::into));
        if violations.is_empty() {
            Ok(CheckedLimits(self))
        } else {
            Err(LimitsError { violations })
        }
    }
}

fn check_heartbeat(http: &HttpLimits) -> Result<(), LimitViolation> {
    if http.response_write_stall > http.keep_alive {
        return Ok(());
    }
    Err(LimitViolation::WriteStallWithinHeartbeat {
        stall: http.response_write_stall,
        heartbeat: http.keep_alive,
    })
}

fn check_http1_buffer(http: &HttpLimits) -> Result<(), LimitViolation> {
    if http.http1_max_buf_bytes >= HttpLimits::MIN_HTTP1_BUFFER_BYTES {
        return Ok(());
    }
    Err(LimitViolation::Http1BufferBelowMinimum {
        bytes: http.http1_max_buf_bytes,
        minimum: HttpLimits::MIN_HTTP1_BUFFER_BYTES,
    })
}

/// The per-address and per-network connection caps.
fn check_connection_caps(http: &HttpLimits) -> Result<(), LimitViolation> {
    if http.max_connections_per_peer == 0 {
        return Err(LimitViolation::NoConnectionPerPeer);
    }
    if http.max_connections_per_network < http.max_connections_per_peer {
        return Err(LimitViolation::NetworkBelowPeer {
            per_network: http.max_connections_per_network,
            per_peer: http.max_connections_per_peer,
        });
    }
    Ok(())
}

fn check_store_slot_requests(http: &HttpLimits) -> Result<(), LimitViolation> {
    if http.max_store_slot_requests_per_peer == 0 {
        return Err(LimitViolation::NoStoreSlotRequestPerPeer);
    }
    Ok(())
}

fn check_export_caps(http: &HttpLimits) -> Result<(), LimitViolation> {
    if http.max_concurrent_exports == 0 {
        return Ok(());
    }
    if http.max_exports_per_peer == 0 {
        return Err(LimitViolation::NoExportPerPeer);
    }
    if http.max_exports_per_peer > http.max_concurrent_exports {
        return Err(LimitViolation::ExportPerPeerAboveGlobal {
            per_peer: http.max_exports_per_peer,
            global: http.max_concurrent_exports,
        });
    }
    Ok(())
}

/// A client's part of the request text memory holds the largest request
/// once parsed and lies within the pool.
fn check_body_share(limits: &Limits) -> Result<(), LimitViolation> {
    let http = &limits.http;
    let text = limits.largest_request_text();
    let needed = HttpLimits::body_memory_for(text);
    if http.body_memory_per_client < needed {
        return Err(LimitViolation::BodyShareBelowLargestRequest {
            per_client: http.body_memory_per_client,
            text,
            needed,
        });
    }
    if http.body_memory_per_client > http.body_memory {
        return Err(LimitViolation::BodyShareAbovePool {
            per_client: http.body_memory_per_client,
            body_memory: http.body_memory,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{LimitViolation, Limits};

    #[test]
    fn the_defaults_pass_every_rule() {
        let checked = Limits::DEFAULT.check().unwrap();
        assert_eq!(*checked.get(), Limits::DEFAULT);
    }

    /// Every broken rule is reported at once, in order, each naming its
    /// fields.
    #[test]
    fn every_broken_rule_is_listed() {
        let mut limits = Limits::DEFAULT;
        limits.assets.upload_memory_bytes = 1;
        limits.http.response_write_stall = limits.http.keep_alive;
        limits.http.http1_max_buf_bytes = 1;
        limits.http.max_connections_per_peer = 0;
        limits.http.max_store_slot_requests_per_peer = 0;
        limits.http.body_memory_per_client = 1;
        let error = limits.check().unwrap_err();
        let kinds: Vec<_> = error
            .violations
            .iter()
            .map(std::mem::discriminant)
            .collect();
        let expected = [
            LimitViolation::UploadMemory(limits.assets.check_upload_memory().unwrap_err()),
            LimitViolation::WriteStallWithinHeartbeat {
                stall: Duration::ZERO,
                heartbeat: Duration::ZERO,
            },
            LimitViolation::Http1BufferBelowMinimum {
                bytes: 0,
                minimum: 0,
            },
            LimitViolation::NoConnectionPerPeer,
            LimitViolation::NoStoreSlotRequestPerPeer,
            LimitViolation::BodyShareBelowLargestRequest {
                per_client: 0,
                text: 0,
                needed: 0,
            },
        ];
        assert_eq!(
            kinds,
            expected
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>()
        );
        let message = error.to_string();
        assert!(
            message.starts_with("the limits break 6 rules:\n  - "),
            "{message}"
        );
        for field in [
            "upload_memory_bytes",
            "http.response_write_stall",
            "http.http1_max_buf_bytes",
            "http.max_connections_per_peer",
            "http.max_store_slot_requests_per_peer",
            "http.body_memory_per_client",
        ] {
            assert!(message.contains(field), "{field} missing from {message}");
        }
    }

    #[test]
    fn a_network_holds_its_addresses_and_a_client_part_of_the_pool() {
        let mut limits = Limits::DEFAULT;
        limits.http.max_connections_per_network = limits.http.max_connections_per_peer - 1;
        limits.http.body_memory_per_client = limits.http.body_memory + 1;
        let violations = limits.check().unwrap_err().violations;
        assert!(matches!(
            violations.as_slice(),
            [
                LimitViolation::NetworkBelowPeer { .. },
                LimitViolation::BodyShareAbovePool { .. }
            ]
        ));
    }

    #[test]
    fn presence_limits_reject_oversized_events_short_idle_and_zero_caps() {
        use crate::{PresenceLimits, PresenceLimitsError};

        let mut limits = Limits::DEFAULT;
        limits.presence.max_event_bytes = PresenceLimits::MAX_EVENT_BYTES_CEILING + 1;
        assert!(matches!(
            limits.check().unwrap_err().violations.as_slice(),
            [LimitViolation::Presence(
                PresenceLimitsError::EventOverNotifyCap { .. }
            )]
        ));

        let mut limits = Limits::DEFAULT;
        limits.presence.idle_timeout = limits.presence.ping_interval;
        assert!(matches!(
            limits.check().unwrap_err().violations.as_slice(),
            [LimitViolation::Presence(
                PresenceLimitsError::IdleWithinPing { .. }
            )]
        ));

        let mut limits = Limits::DEFAULT;
        limits.presence.subscriber_queue = 0;
        assert!(matches!(
            limits.check().unwrap_err().violations.as_slice(),
            [LimitViolation::Presence(PresenceLimitsError::ZeroCap {
                field: "subscriber_queue"
            })]
        ));
    }

    #[test]
    fn export_per_peer_cap_must_fit_global_export_cap_when_enabled() {
        let mut zero = Limits::DEFAULT;
        zero.http.max_exports_per_peer = 0;
        assert!(matches!(
            zero.check().unwrap_err().violations.as_slice(),
            [LimitViolation::NoExportPerPeer]
        ));

        let mut above = Limits::DEFAULT;
        above.http.max_concurrent_exports = 2;
        above.http.max_exports_per_peer = 3;
        assert!(matches!(
            above.check().unwrap_err().violations.as_slice(),
            [LimitViolation::ExportPerPeerAboveGlobal {
                per_peer: 3,
                global: 2,
            }]
        ));

        let mut disabled = Limits::DEFAULT;
        disabled.http.max_concurrent_exports = 0;
        disabled.http.max_exports_per_peer = 1;
        assert!(disabled.check().is_ok());
    }
}
