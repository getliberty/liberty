//! How fast request and response data must move: a request body's
//! size-aware deadline ([`BodyReadDeadline`]) and a response's minimum rate
//! ([`MinResponseRate`], [`MinDataRate`]). Fields of
//! [`HttpLimits`](super::HttpLimits).

use std::num::NonZeroU64;
use std::time::Duration;

/// The deadline of a request body: `base`, extended by `per_mib` for every
/// MiB that arrives, so a body that keeps arriving at the allowed rate or
/// faster is never cut, while a trickled one cannot hold its request slot
/// for longer than `base` plus what it sent (the request timeout bounds
/// the whole request; on upload routes it grows by the same allowance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyReadDeadline {
    /// The time a body has before its first byte counts.
    pub base: Duration,
    /// The time each MiB received adds.
    pub per_mib: Duration,
}

/// Whether response data must be taken at a minimum rate. Off only when
/// configured so, never through a zero rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MinResponseRate {
    /// A response taken below this rate is ended.
    Enforced(MinDataRate),
    /// No minimum rate (`response_write_stall` still applies).
    Disabled,
}

impl MinResponseRate {
    /// The rate, when one is enforced.
    pub const fn enforced(self) -> Option<MinDataRate> {
        match self {
            Self::Enforced(rate) => Some(rate),
            Self::Disabled => None,
        }
    }
}

/// A minimum data rate: after `grace` of waiting, at least
/// `bytes_per_second` on average over the whole wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MinDataRate {
    /// The lowest average rate accepted once the grace is over.
    pub bytes_per_second: NonZeroU64,
    /// How long data may wait before the rate is checked.
    pub grace: Duration,
}

impl MinDataRate {
    /// How long `bytes` may take at this rate: the grace, plus `bytes` at
    /// `bytes_per_second` (saturating). `O(1)`. The deadline of a query
    /// result ([`HttpLimits::result_deadline`](super::HttpLimits::result_deadline))
    /// and the allowed age of an export snapshot that has read `bytes`.
    pub fn deadline(&self, bytes: u64) -> Duration {
        let sending = bytes.saturating_mul(1_000_000) / self.bytes_per_second;
        self.grace.saturating_add(Duration::from_micros(sending))
    }

    /// Whether `bytes` taken during `waited` falls below the rate: only
    /// once `waited` is past the grace.
    pub fn too_slow(&self, bytes: u64, waited: Duration) -> bool {
        if waited < self.grace {
            return false;
        }
        // bytes / waited < rate, without floats: bytes * 1e6 < rate * µs.
        let required = u128::from(self.bytes_per_second.get()) * waited.as_micros();
        u128::from(bytes) * 1_000_000 < required
    }
}

impl BodyReadDeadline {
    /// The time `bytes` received add to the deadline (proportional, no
    /// rounding up to a whole MiB), or `None` when that is more than a
    /// `Duration` holds: then the body has no deadline of its own (the
    /// request timeout still bounds it).
    pub fn allowance(&self, bytes: usize) -> Option<Duration> {
        let bytes = u32::try_from(bytes).ok()?;
        self.per_mib.checked_mul(bytes).map(|time| time / (1 << 20))
    }

    /// [`allowance`](Self::allowance) of `bytes`, saturating at
    /// `Duration::MAX` instead of overflowing: a total function, so a
    /// deadline built from it always exists. O(1).
    pub fn saturating_allowance(&self, bytes: usize) -> Duration {
        let nanos = self.per_mib.as_nanos().saturating_mul(bytes as u128) >> 20;
        if nanos >= Duration::MAX.as_nanos() {
            Duration::MAX
        } else {
            Duration::from_nanos_u128(nanos)
        }
    }
}
