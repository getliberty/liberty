//! Bounded single-use login `sid` table ([`SidExchange`]) shared by password
//! login and [`DevLogin`](crate::DevLogin).
//!
//! **Security (human review: auth):** every `sid` is 256 random bits from
//! `secret::Secret`, stored only as its 32-byte SHA-256 [`SecretDigest`],
//! single-use, bounded in memory, and expires after
//! [`AuthLimits::sid_ttl`].

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use liberty_core::AuthLimits;

use crate::secret::{Secret, SecretDigest};

/// Default cap on pending sids in a [`SidExchange`] (evicts earliest-expiring
/// entry when full so memory stays strictly bounded).
pub const DEFAULT_MAX_PENDING_SIDS: usize = 64;

/// A freshly issued one-time login session id (64 lowercase hex digits, 256
/// bits). Wiped on drop and never printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionId(Secret);

impl SessionId {
    /// The sid text, for the redirect location (`#sid=…` or `?sid=…`).
    pub fn as_str(&self) -> &str {
        self.0.expose()
    }
}

/// Never prints the sid.
impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("SessionId", f)
    }
}

/// Why a sid could not be issued or traded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SidExchangeError {
    /// The sid is unknown, already used or expired.
    #[error("Session not found")]
    SessionNotFound,
    /// A thread panicked while holding the sid table; unusable until restart.
    #[error("the login sid table is poisoned by an earlier panic")]
    Poisoned,
}

impl SidExchangeError {
    fn poisoned<T>(_guard: PoisonError<T>) -> Self {
        Self::Poisoned
    }
}

struct PendingSid<T> {
    payload: T,
    expires: Instant,
}

type Pending<T> = HashMap<SecretDigest, PendingSid<T>>;

/// Bounded in-memory table of pending single-use login `sid`s mapped to a
/// payload `T` (e.g. [`SessionToken`](crate::SessionToken) or `()`).
///
/// Sids are keyed by 32-byte SHA-256 [`SecretDigest`] so lookup timing reveals
/// nothing about pending sid text.
pub struct SidExchange<T> {
    ttl: Duration,
    max_pending: usize,
    pending: Mutex<Pending<T>>,
}

impl<T> SidExchange<T> {
    /// Creates a sid exchange with `ttl` (from [`AuthLimits::sid_ttl`]) and
    /// capacity `max_pending` (at least 1).
    pub fn new(ttl: Duration, max_pending: usize) -> Self {
        Self {
            ttl,
            max_pending: max_pending.max(1),
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Creates a sid exchange configured from `limits.sid_ttl`.
    pub fn from_limits(limits: &AuthLimits, max_pending: usize) -> Self {
        Self::new(limits.sid_ttl, max_pending)
    }

    /// The configured sid lifetime.
    pub const fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Issues a single-use [`SessionId`] valid until `now + self.ttl`; when
    /// full, the earliest-expiring one makes room. For callers who proved a
    /// credential: anyone else could end other people's logins with it
    /// ([`issue_if_room`](Self::issue_if_room)).
    pub fn issue(&self, payload: T, now: Instant) -> Result<SessionId, SidExchangeError> {
        let mut pending = self.pending.lock().map_err(SidExchangeError::poisoned)?;
        pending.retain(|_, entry| is_live(entry.expires, now));
        if pending.len() >= self.max_pending
            && let Some(earliest) = pending
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(digest, _)| *digest)
        {
            pending.remove(&earliest);
        }
        Ok(self.insert(&mut pending, payload, now))
    }

    /// [`issue`](Self::issue) that never touches another pending sid:
    /// `None` when `max_pending` live ones are held. O(1); O(pending) when
    /// full, to drop the expired ones.
    pub(crate) fn issue_if_room(
        &self,
        payload: T,
        now: Instant,
    ) -> Result<Option<SessionId>, SidExchangeError> {
        let mut pending = self.pending.lock().map_err(SidExchangeError::poisoned)?;
        if pending.len() >= self.max_pending {
            pending.retain(|_, entry| is_live(entry.expires, now));
        }
        Ok((pending.len() < self.max_pending).then(|| self.insert(&mut pending, payload, now)))
    }

    fn insert(&self, pending: &mut Pending<T>, payload: T, now: Instant) -> SessionId {
        let sid = SessionId(Secret::generate());
        let expires = now + self.ttl;
        pending.insert(sid.0.digest(), PendingSid { payload, expires });
        sid
    }

    /// Trades `sid` for its stored payload, once.
    pub fn redeem(&self, sid: &str, now: Instant) -> Result<T, SidExchangeError> {
        let mut pending = self.pending.lock().map_err(SidExchangeError::poisoned)?;
        match pending.remove(&SecretDigest::of(sid)) {
            Some(entry) if is_live(entry.expires, now) => Ok(entry.payload),
            Some(_) | None => Err(SidExchangeError::SessionNotFound),
        }
    }
}

/// Never prints pending sids or payloads.
impl<T> fmt::Debug for SidExchange<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SidExchange")
            .field("ttl", &self.ttl)
            .field("max_pending", &self.max_pending)
            .finish_non_exhaustive()
    }
}

fn is_live(expires: Instant, now: Instant) -> bool {
    expires > now
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid_exchange_is_single_use_bounded_and_expires_after_ttl() {
        let ttl = Duration::from_secs(30);
        let exchange = SidExchange::new(ttl, 3);
        let now = Instant::now();

        let sid = exchange.issue("tok-1", now).unwrap();
        assert_eq!(sid.as_str().len(), 64);
        assert_eq!(format!("{sid:?}"), "SessionId(<redacted>)");
        assert!(!format!("{exchange:?}").contains("tok-1"));
        assert_eq!(exchange.redeem(sid.as_str(), now), Ok("tok-1"));
        assert_eq!(
            exchange.redeem(sid.as_str(), now),
            Err(SidExchangeError::SessionNotFound)
        );

        let expired = exchange.issue("tok-exp", now).unwrap();
        assert_eq!(
            exchange.redeem(expired.as_str(), now + ttl),
            Err(SidExchangeError::SessionNotFound)
        );

        // Bounding: issuing 4 entries with cap 3 evicts the earliest.
        let s1 = exchange.issue("1", now).unwrap();
        let s2 = exchange.issue("2", now + Duration::from_millis(1)).unwrap();
        let s3 = exchange.issue("3", now + Duration::from_millis(2)).unwrap();
        let s4 = exchange.issue("4", now + Duration::from_millis(3)).unwrap();
        assert_eq!(
            exchange.redeem(s1.as_str(), now),
            Err(SidExchangeError::SessionNotFound)
        );
        assert_eq!(exchange.redeem(s2.as_str(), now), Ok("2"));
        assert_eq!(exchange.redeem(s3.as_str(), now), Ok("3"));
        assert_eq!(exchange.redeem(s4.as_str(), now), Ok("4"));
    }

    #[test]
    fn a_full_exchange_refuses_until_a_sid_is_used_or_expires() {
        let ttl = Duration::from_secs(30);
        let exchange = SidExchange::new(ttl, 2);
        let now = Instant::now();
        let issue = |at| exchange.issue_if_room((), at).unwrap();
        let (first, _second) = (issue(now).unwrap(), issue(now).unwrap());
        assert_eq!(issue(now), None);
        assert_eq!(exchange.redeem(first.as_str(), now), Ok(()));
        assert!(issue(now).is_some());
        assert_eq!(issue(now), None);
        assert!(issue(now + ttl).is_some());
    }
}
