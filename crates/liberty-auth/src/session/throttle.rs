//! [`FailureThrottle`]: GCRA failed-authentication throttling per client
//! address (per minute) and per account (per hour) using `governor` (SEC-8,
//! decision `2026-12-09-m5-dependencies`, M5 Tasks F0b and A1).
//!
//! **Strict separation & `DoS` bounds (human review: auth):**
//! - [`FailureThrottle::check`] and [`FailureThrottle::check_both`] are
//!   strictly **read-only**: they inspect the key's GCRA TAT directly against
//!   the exact same `QuantaClock` `governor` uses without consuming failure
//!   quota, so successful logins and repeated checks never eat into the budget.
//! - [`FailureThrottle::record_failure`] and
//!   [`FailureThrottle::record_failure_both`] advance GCRA state via `governor`.
//! - Accounts are keyed by 32-byte [`SecretDigest`] of the normalized
//!   lowercased account string (no plaintext e-mails retained in memory, fixed
//!   size against memory amplification).
//! - Both keyed stores use [`BoundedKeyedStateStore`], strictly capped at
//!   `max_entries` with `O(log M)` earliest-TAT eviction so random 1-strike
//!   spray traffic evicts itself and never evicts an actively attacked account.

use std::fmt;
use std::hash::Hash;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use governor::clock::Clock as _;
use governor::{Quota, RateLimiter};
use liberty_core::AuthLimits;

use super::bounded_store::{AnchoredClock, BoundedKeyedStateStore};
use crate::secret::SecretDigest;

/// The principal key tracked by [`FailureThrottle`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClientKey {
    /// Client IP address (throttled by `failed_auth_per_minute_per_address`).
    Address(IpAddr),
    /// Account identifier (case-insensitively normalized and hashed to a
    /// 32-byte digest; throttled by `failed_login_per_hour_per_account`).
    Account(String),
}

/// Returned when a caller exceeded the failed-authentication quota (429 with
/// `Retry-After`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("too many failed authentication attempts; retry after {retry_after:?}")]
pub struct Throttled {
    /// Minimum wait duration before retrying.
    pub retry_after: Duration,
}

/// Why constructing a [`FailureThrottle`] from [`AuthLimits`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ThrottleError {
    /// One of the failed-auth rate limits in [`AuthLimits`] was zero.
    #[error("{0} must be non-zero")]
    ZeroQuota(&'static str),
}

struct Bucket<K: Hash + Eq + Clone> {
    quota: Quota,
    clock: AnchoredClock,
    store: BoundedKeyedStateStore<K>,
    limiter: RateLimiter<K, BoundedKeyedStateStore<K>, AnchoredClock>,
}

impl<K: Hash + Eq + Clone> Bucket<K> {
    fn new(quota: Quota, max_entries: usize) -> Self {
        let clock = AnchoredClock::new();
        let store = BoundedKeyedStateStore::new(max_entries);
        let limiter = RateLimiter::new(quota, store.clone(), clock.clone());
        Self {
            quota,
            clock,
            store,
            limiter,
        }
    }

    /// Strictly read-only GCRA check using the exact `QuantaClock` origin.
    fn check(&self, key: &K) -> Result<(), Throttled> {
        let now = self.clock.now_nanos();
        match self.store.read_only_wait(key, self.quota, now) {
            Some(retry_after) => Err(Throttled { retry_after }),
            None => Ok(()),
        }
    }

    /// Consumes one failure cell in `governor`.
    fn record_failure(&self, key: &K) -> Result<(), Throttled> {
        match self.limiter.check_key(key) {
            Ok(()) => Ok(()),
            Err(not_until) => {
                let wait = not_until
                    .wait_time_from(self.clock.now())
                    .max(Duration::from_nanos(1));
                Err(Throttled { retry_after: wait })
            }
        }
    }

    fn retain_recent(&self) {
        self.store.retain_recent(self.clock.now_nanos());
    }

    fn len(&self) -> usize {
        self.store.len()
    }
}

struct ThrottleState {
    addresses: Bucket<IpAddr>,
    accounts: Bucket<SecretDigest>,
}

/// Per-address and per-account GCRA failed-authentication throttle.
/// Cheap to clone (`Arc` around the bounded keyed limiters).
#[derive(Clone)]
pub struct FailureThrottle {
    state: Arc<ThrottleState>,
}

impl FailureThrottle {
    /// Builds a [`FailureThrottle`] from [`AuthLimits`], validating that both
    /// quotas are non-zero and capping each keyed store at
    /// [`AuthLimits::token_cache_misses`] (minimum 1).
    pub fn new(limits: &AuthLimits) -> Result<Self, ThrottleError> {
        let per_minute = NonZeroU32::new(limits.failed_auth_per_minute_per_address).ok_or(
            ThrottleError::ZeroQuota("failed_auth_per_minute_per_address"),
        )?;
        let per_hour = NonZeroU32::new(limits.failed_login_per_hour_per_account).ok_or(
            ThrottleError::ZeroQuota("failed_login_per_hour_per_account"),
        )?;
        let max_entries = limits.token_cache_misses.max(1);
        Ok(Self {
            state: Arc::new(ThrottleState {
                addresses: Bucket::new(Quota::per_minute(per_minute), max_entries),
                accounts: Bucket::new(Quota::per_hour(per_hour), max_entries),
            }),
        })
    }

    /// The replenishment interval for the per-address failure quota.
    pub fn address_replenish_interval(&self) -> Duration {
        self.state.addresses.quota.replenish_interval()
    }

    /// The replenishment interval for the per-account failure quota.
    pub fn account_replenish_interval(&self) -> Duration {
        self.state.accounts.quota.replenish_interval()
    }

    /// Read-only check whether `key` is currently throttled. Never consumes
    /// failure quota, so successful authentications or repeated checks cannot
    /// exhaust a caller's budget.
    pub fn check(&self, key: &ClientKey) -> Result<(), Throttled> {
        match key {
            ClientKey::Address(ip) => self.state.addresses.check(ip),
            ClientKey::Account(account) => self.state.accounts.check(&account_digest(account)),
        }
    }

    /// Read-only check across both client `address` and `account` (for login
    /// handlers). If either or both are throttled, returns the larger
    /// `retry_after`.
    pub fn check_both(&self, address: IpAddr, account: &str) -> Result<(), Throttled> {
        let addr_res = self.state.addresses.check(&address);
        let acct_res = self.state.accounts.check(&account_digest(account));
        combine_throttled(addr_res, acct_res)
    }

    /// Records a failed authentication attempt for `key`, consuming one unit
    /// of its failure quota. Returns `Err(Throttled)` when the quota is
    /// exceeded.
    pub fn record_failure(&self, key: &ClientKey) -> Result<(), Throttled> {
        match key {
            ClientKey::Address(ip) => self.state.addresses.record_failure(ip),
            ClientKey::Account(account) => {
                self.state.accounts.record_failure(&account_digest(account))
            }
        }
    }

    /// Records a failed login attempt against both `address` and `account`
    /// without short-circuiting, returning the larger `retry_after` if either
    /// quota is exceeded.
    pub fn record_failure_both(&self, address: IpAddr, account: &str) -> Result<(), Throttled> {
        let addr_res = self.state.addresses.record_failure(&address);
        let acct_res = self.state.accounts.record_failure(&account_digest(account));
        combine_throttled(addr_res, acct_res)
    }

    /// Prunes entries whose GCRA TAT has passed.
    pub fn retain_recent(&self) {
        self.state.addresses.retain_recent();
        self.state.accounts.retain_recent();
    }

    /// Number of currently tracked address and account keys (strictly bounded
    /// by `AuthLimits::token_cache_misses.max(1)` per side).
    pub fn tracked_keys(&self) -> (usize, usize) {
        (self.state.addresses.len(), self.state.accounts.len())
    }
}

fn account_digest(account: &str) -> SecretDigest {
    let normalized = account.trim().to_lowercase();
    SecretDigest::of(&normalized)
}

fn combine_throttled(
    first: Result<(), Throttled>,
    second: Result<(), Throttled>,
) -> Result<(), Throttled> {
    match (first, second) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(a), Ok(())) => Err(a),
        (Ok(()), Err(b)) => Err(b),
        (Err(a), Err(b)) => Err(Throttled {
            retry_after: a.retry_after.max(b.retry_after),
        }),
    }
}

impl fmt::Debug for FailureThrottle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FailureThrottle")
            .field("address_quota", &self.state.addresses.quota)
            .field("account_quota", &self.state.accounts.quota)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    #[test]
    fn default_limits_construct_valid_governor_quotas() {
        let throttle = FailureThrottle::new(&AuthLimits::DEFAULT).unwrap();
        // 30 / minute = 1 every 2 s; 20 / hour = 1 every 180 s.
        assert_eq!(
            throttle.address_replenish_interval(),
            Duration::from_secs(2)
        );
        assert_eq!(
            throttle.account_replenish_interval(),
            Duration::from_secs(180)
        );
        let key = ClientKey::Address(IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(throttle.check(&key), Ok(()));
    }

    #[test]
    fn zero_quotas_are_rejected() {
        let zero_addr = AuthLimits {
            failed_auth_per_minute_per_address: 0,
            ..AuthLimits::DEFAULT
        };
        assert_eq!(
            FailureThrottle::new(&zero_addr).unwrap_err(),
            ThrottleError::ZeroQuota("failed_auth_per_minute_per_address")
        );

        let zero_acct = AuthLimits {
            failed_login_per_hour_per_account: 0,
            ..AuthLimits::DEFAULT
        };
        assert_eq!(
            FailureThrottle::new(&zero_acct).unwrap_err(),
            ThrottleError::ZeroQuota("failed_login_per_hour_per_account")
        );
    }
}
