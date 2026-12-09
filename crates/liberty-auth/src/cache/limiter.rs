//! [`LookupLimiter`]: the bound on concurrent credential lookups.
//! Human review: auth.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::authenticator::AuthError;

/// Every lookup slot is taken: [`AuthError::Busy`] (503) at the
/// authenticators, `BoundedLookupError::Busy` for `BoundedLookups`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Saturated;

impl From<Saturated> for AuthError {
    fn from(Saturated: Saturated) -> Self {
        Self::Busy
    }
}

/// Bounds concurrent store lookups on cache misses (`AuthLimits::token_lookups`).
/// Never waits: a saturated limiter immediately answers [`Saturated`]
/// (503) so a burst of unknown credentials cannot exhaust the database pool.
/// One atomic counter, no lock.
#[derive(Debug)]
pub(crate) struct LookupLimiter {
    running: AtomicUsize,
    max: usize,
}

/// One in-flight lookup slot; dropping it releases the permit.
#[derive(Debug)]
pub(crate) struct LookupPermit<'a> {
    limiter: &'a LookupLimiter,
}

impl LookupLimiter {
    pub(crate) const fn new(max: usize) -> Self {
        Self {
            running: AtomicUsize::new(0),
            max,
        }
    }

    /// Acquires one lookup slot, or [`Saturated`] when every slot is taken.
    pub(crate) fn try_acquire(&self) -> Result<LookupPermit<'_>, Saturated> {
        let taken = self
            .running
            .try_update(Ordering::AcqRel, Ordering::Acquire, |running| {
                (running < self.max).then_some(running + 1)
            })
            .is_ok();
        if taken {
            Ok(LookupPermit { limiter: self })
        } else {
            Err(Saturated)
        }
    }
}

impl Drop for LookupPermit<'_> {
    fn drop(&mut self) {
        self.limiter.running.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_limiter_is_busy_until_a_permit_drops() {
        let limiter = LookupLimiter::new(2);
        let first = limiter.try_acquire().unwrap();
        let _second = limiter.try_acquire().unwrap();
        assert!(matches!(limiter.try_acquire(), Err(Saturated)));
        assert!(matches!(AuthError::from(Saturated), AuthError::Busy));
        drop(first);
        assert!(limiter.try_acquire().is_ok());
        assert!(matches!(
            LookupLimiter::new(0).try_acquire(),
            Err(Saturated)
        ));
    }
}
