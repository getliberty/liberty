//! [`BoundedLookups`]: auth's lookup bounds for a credential table read
//! outside this crate (`liberty-manage`'s principal resolver), so a flood
//! of unknown tokens costs no more database round trips there than at the
//! API's authenticators. Human review: auth.
//!
//! Only refusals are cached: a found credential is read again on every
//! call, so a revoked token, an expired session or a disabled user stops at
//! the next call (MCP authenticates again after a person confirms). Every
//! read holds one [`LookupLimiter`] slot.

use std::fmt;
use std::future::Future;
use std::sync::Mutex;
use std::time::Instant;

use liberty_core::AuthLimits;

use super::digest::{Cached, DigestCache};
use super::limiter::{LookupLimiter, Saturated};
use crate::secret::SecretDigest;
use crate::sync::lock;

/// Monotonic clock for the refusal cache's TTL (`Instant::now` in production).
type MonoClock = Box<dyn Fn() -> Instant + Send + Sync>;

/// Why a [`BoundedLookups::lookup`] gave no answer.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum BoundedLookupError<E> {
    /// [`AuthLimits::token_lookups`] reads are already running: answer 503
    /// and retry later; never a refusal.
    #[error("too many credential lookups at once; retry shortly")]
    Busy,
    /// The backing table could not be read.
    #[error(transparent)]
    Source(E),
}

/// Reads of a digest-keyed credential table behind a refusal cache
/// ([`AuthLimits::token_cache_ttl`], at most
/// [`AuthLimits::token_cache_misses`] digests) and a concurrency bound
/// ([`AuthLimits::token_lookups`]).
pub struct BoundedLookups {
    refused: Mutex<DigestCache<()>>,
    limiter: LookupLimiter,
    clock: MonoClock,
}

impl BoundedLookups {
    /// Bounds sized from `limits`.
    pub fn new(limits: &AuthLimits) -> Self {
        Self {
            refused: Mutex::new(DigestCache::new(
                limits.token_cache_ttl,
                0,
                limits.token_cache_misses,
            )),
            limiter: LookupLimiter::new(limits.token_lookups),
            clock: Box::new(Instant::now),
        }
    }

    /// What `read` finds for the credential with SHA-256 digest `sha256`:
    /// `None` straight from the cache when it was refused within the TTL
    /// (no read), else `read()` holding one lookup slot, a refusal then
    /// cached. `O(1)` besides the read.
    ///
    /// # Errors
    /// [`BoundedLookupError::Busy`] when every slot is taken (nothing is
    /// read); [`BoundedLookupError::Source`] when `read` fails (nothing is
    /// cached).
    pub async fn lookup<V, E, F>(
        &self,
        sha256: &[u8; 32],
        read: impl FnOnce() -> F,
    ) -> Result<Option<V>, BoundedLookupError<E>>
    where
        F: Future<Output = Result<Option<V>, E>>,
    {
        let digest = SecretDigest::from_bytes(*sha256);
        if let Some(Cached::Missing) = lock(&self.refused).get(&digest, (self.clock)()) {
            return Ok(None);
        }
        let _permit = self
            .limiter
            .try_acquire()
            .map_err(|Saturated| BoundedLookupError::Busy)?;
        let found = read().await.map_err(BoundedLookupError::Source)?;
        if found.is_none() {
            // The expiries `put` returns are not counted: this refusal
            // cache backs management lookups and exports no cache stats.
            lock(&self.refused).put(digest, None, (self.clock)());
        }
        Ok(found)
    }
}

/// Never prints cached digests.
impl fmt::Debug for BoundedLookups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedLookups").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use super::*;

    const LIMITS: AuthLimits = AuthLimits {
        token_cache_ttl: Duration::from_secs(5),
        token_lookups: 2,
        ..AuthLimits::DEFAULT
    };

    /// Bounds on a clock that moves only when the test says so.
    fn bounds() -> (BoundedLookups, Arc<AtomicU64>) {
        let start = Instant::now();
        let elapsed = Arc::new(AtomicU64::new(0));
        let clock = Arc::clone(&elapsed);
        let lookups = BoundedLookups {
            clock: Box::new(move || start + Duration::from_secs(clock.load(Ordering::SeqCst))),
            ..BoundedLookups::new(&LIMITS)
        };
        (lookups, elapsed)
    }

    async fn read(
        lookups: &BoundedLookups,
        sha256: [u8; 32],
        found: Option<u8>,
        reads: &AtomicU64,
    ) -> Result<Option<u8>, BoundedLookupError<&'static str>> {
        lookups
            .lookup(&sha256, || {
                reads.fetch_add(1, Ordering::SeqCst);
                ready(Ok(found))
            })
            .await
    }

    #[tokio::test]
    async fn a_refusal_is_cached_until_its_time_to_live_ends() {
        let (lookups, elapsed) = bounds();
        let reads = AtomicU64::new(0);
        for _ in 0..1_000 {
            assert_eq!(read(&lookups, [1; 32], None, &reads).await, Ok(None));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1, "one read for a flood");
        elapsed.store(5, Ordering::SeqCst);
        assert_eq!(read(&lookups, [1; 32], None, &reads).await, Ok(None));
        assert_eq!(reads.load(Ordering::SeqCst), 2, "read again after the TTL");
    }

    #[tokio::test]
    async fn a_found_credential_is_read_on_every_call() {
        let (lookups, _) = bounds();
        let reads = AtomicU64::new(0);
        for _ in 0..3 {
            assert_eq!(read(&lookups, [2; 32], Some(7), &reads).await, Ok(Some(7)));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_failed_read_is_never_cached() {
        let (lookups, _) = bounds();
        let failed = lookups
            .lookup(&[3; 32], || ready(Err::<Option<u8>, _>("down")))
            .await;
        assert_eq!(failed, Err(BoundedLookupError::Source("down")));
        let reads = AtomicU64::new(0);
        assert_eq!(read(&lookups, [3; 32], Some(1), &reads).await, Ok(Some(1)));
    }

    #[tokio::test]
    async fn reads_beyond_the_lookup_bound_are_busy_and_never_run() {
        let (lookups, _) = bounds();
        let mut context = Context::from_waker(Waker::noop());
        let hang = || pending::<Result<Option<u8>, &'static str>>();
        let mut first = Box::pin(lookups.lookup(&[4; 32], hang));
        let mut second = Box::pin(lookups.lookup(&[5; 32], hang));
        assert!(first.as_mut().poll(&mut context).is_pending());
        assert!(second.as_mut().poll(&mut context).is_pending());
        let reads = AtomicU64::new(0);
        assert_eq!(
            read(&lookups, [6; 32], None, &reads).await,
            Err(BoundedLookupError::Busy)
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "a busy lookup reads nothing"
        );
        drop(first);
        assert!(matches!(
            read(&lookups, [6; 32], None, &reads).await,
            Ok(None)
        ));
        assert!(matches!(second.as_mut().poll(&mut context), Poll::Pending));
    }
}
