//! [`CacheStats`]: the one counter type every per-node cache keeps for the
//! catalog's `liberty.cache.{hits,misses,evictions}` rows. A cache counts
//! into it on its own lookup path (one relaxed atomic add, no lock, no
//! allocation); the server reads a [`CacheTally`] at collection time, so
//! nothing is counted twice and nothing is recorded per request.
//!
//! With the `quick-cache` feature, [`CountEvictions`] is the `quick_cache`
//! lifecycle that counts its cache's evictions (and otherwise behaves as
//! `quick_cache`'s default: evicted entries are dropped outside the shard
//! lock).

use std::ops::Add;
use std::sync::atomic::{AtomicU64, Ordering};

/// Lookups a cache answered, lookups it could not, and entries its own
/// bounds dropped. Cumulative, monotonic; relaxed atomics (a collection
/// may see one count a moment before another, never a lost count).
#[derive(Debug, Default)]
pub struct CacheStats {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl CacheStats {
    /// All counts at zero.
    pub const fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    /// One lookup answered from the cache. `O(1)`.
    #[inline]
    pub fn hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    /// One lookup the cache could not answer (the caller reads or compiles
    /// it). `O(1)`.
    #[inline]
    pub fn miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    /// `entries` dropped by the cache's own bounds (its capacity or time to
    /// live), not by an explicit invalidation. `O(1)`.
    #[inline]
    pub fn evicted(&self, entries: u64) {
        self.evictions.fetch_add(entries, Ordering::Relaxed);
    }

    /// The counts now.
    pub fn tally(&self) -> CacheTally {
        CacheTally {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
        }
    }
}

/// A [`CacheStats`] read at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheTally {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups the cache could not answer.
    pub misses: u64,
    /// Entries the cache's bounds dropped.
    pub evictions: u64,
}

/// Two caches of one kind (a node's token and session credentials) as one.
impl Add for CacheTally {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            hits: self.hits.saturating_add(other.hits),
            misses: self.misses.saturating_add(other.misses),
            evictions: self.evictions.saturating_add(other.evictions),
        }
    }
}

#[cfg(feature = "quick-cache")]
mod lifecycle {
    use std::sync::Arc;

    use quick_cache::Lifecycle;
    use quick_cache::sync::DefaultLifecycle;

    use super::CacheStats;

    /// A `quick_cache` lifecycle that counts each eviction into its
    /// [`CacheStats`] (`quick_cache` also reports an insert too heavy to be
    /// admitted at all this way), then hands the entry to the default
    /// lifecycle, which drops it after the shard lock is released.
    #[derive(Debug, Clone)]
    pub struct CountEvictions(pub Arc<CacheStats>);

    impl<K, V> Lifecycle<K, V> for CountEvictions {
        type RequestState = <DefaultLifecycle<K, V> as Lifecycle<K, V>>::RequestState;

        #[inline]
        fn on_evict(&self, state: &mut Self::RequestState, key: K, val: V) {
            self.0.evicted(1);
            DefaultLifecycle::default().on_evict(state, key, val);
        }
    }
}

#[cfg(feature = "quick-cache")]
pub use lifecycle::CountEvictions;

#[cfg(test)]
mod tests {
    use super::{CacheStats, CacheTally};

    #[test]
    fn each_count_moves_alone_and_tallies_add() {
        let stats = CacheStats::new();
        stats.hit();
        stats.hit();
        stats.miss();
        stats.evicted(3);
        let tally = stats.tally();
        assert_eq!(
            tally,
            CacheTally {
                hits: 2,
                misses: 1,
                evictions: 3
            }
        );
        assert_eq!(
            tally + tally,
            CacheTally {
                hits: 4,
                misses: 2,
                evictions: 6
            }
        );
    }
}
