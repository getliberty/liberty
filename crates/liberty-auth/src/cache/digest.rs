//! [`DigestCache`]: the digest-keyed lookup cache.
//!
//! Found entries and missing digests live in separate bounded maps, each with
//! its own capacity and O(1)-amortized oldest-first expiry queue, so a flood
//! of unknown tokens or sessions can neither grow memory nor evict valid
//! cached entries. Pure clock: callers pass `now: Instant` so TTL rules test
//! deterministically without sleeping. Human review: auth.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::time::{Duration, Instant};

use liberty_core::AuthLimits;

use crate::secret::SecretDigest;

/// A fresh lookup result from [`DigestCache::get`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cached<'a, V> {
    /// The backing table held a value for this key.
    Found(&'a V),
    /// The backing table held no value for this key.
    Missing,
}

/// Bounded TTL cache keyed by `K` (defaulting to [`SecretDigest`]), keeping
/// found values and negative lookups in separate bounded partitions.
#[derive(Debug)]
pub(crate) struct DigestCache<V, K = SecretDigest> {
    found: Expiring<K, V>,
    missing: Expiring<K, ()>,
}

impl<V, K> DigestCache<V, K>
where
    K: Eq + Hash + Clone,
{
    /// Builds a cache sized from [`AuthLimits`].
    pub(crate) fn from_limits(limits: &AuthLimits) -> Self {
        Self::new(
            limits.token_cache_ttl,
            limits.token_cache_entries,
            limits.token_cache_misses,
        )
    }

    /// Builds a cache with explicit TTL and per-partition capacities.
    pub(crate) fn new(ttl: Duration, found_capacity: usize, missing_capacity: usize) -> Self {
        Self {
            found: Expiring::new(ttl, found_capacity),
            missing: Expiring::new(ttl, missing_capacity),
        }
    }

    /// Returns a fresh cached lookup for `key` at `now`, or `None` when
    /// absent or expired. `O(1)`.
    pub(crate) fn get(&self, key: &K, now: Instant) -> Option<Cached<'_, V>> {
        if let Some(value) = self.found.get(key, now) {
            return Some(Cached::Found(value));
        }
        self.missing.get(key, now).map(|()| Cached::Missing)
    }

    /// Stores `found` for `key` at `now` in the matching partition (clearing
    /// the opposite partition). A partition full of fresh entries keeps no
    /// new entry; the caller's lookup is still answered uncached. `O(1)`
    /// amortized. Returns how many entries of that partition it dropped
    /// because their time to live ended (evictions).
    pub(crate) fn put(&mut self, key: K, found: Option<V>, now: Instant) -> u64 {
        if let Some(value) = found {
            self.missing.remove(&key);
            self.found.put(key, value, now)
        } else {
            self.found.remove(&key);
            self.missing.put(key, (), now)
        }
    }

    /// Explicitly removes `key` from both partitions. `O(1)`.
    pub(crate) fn invalidate(&mut self, key: &K) {
        self.found.remove(key);
        self.missing.remove(key);
    }

    /// Explicitly removes every entry whose key satisfies `predicate`.
    pub(crate) fn invalidate_where(&mut self, predicate: impl Fn(&K) -> bool) {
        self.found.remove_where(&predicate);
        self.missing.remove_where(&predicate);
    }

    /// Removes every found entry whose value satisfies `predicate`: O(n)
    /// over the found partition (bounded by its capacity). Negative
    /// entries hold no value and stay.
    pub(crate) fn invalidate_found_where(&mut self, predicate: impl Fn(&V) -> bool) {
        self.found.entries.retain(|_, (value, _)| !predicate(value));
    }
}

/// Values by key, each fresh for `ttl` after insertion, bounded to `capacity`.
#[derive(Debug)]
struct Expiring<K, V> {
    entries: HashMap<K, (V, Instant)>,
    /// Insertion instants oldest first. Re-inserting or removing a key leaves
    /// a stale queue entry skipped lazily when popped.
    queue: VecDeque<(Instant, K)>,
    ttl: Duration,
    capacity: usize,
}

impl<K, V> Expiring<K, V>
where
    K: Eq + Hash + Clone,
{
    fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            queue: VecDeque::new(),
            ttl,
            capacity,
        }
    }

    fn get(&self, key: &K, now: Instant) -> Option<&V> {
        self.entries
            .get(key)
            .filter(|(_, fetched)| self.fresh(*fetched, now))
            .map(|(value, _)| value)
    }

    /// Stores `value` unless full of fresh entries; returns how many
    /// expired entries it dropped first.
    fn put(&mut self, key: K, value: V, now: Instant) -> u64 {
        let expired = self.drop_expired(now);
        if self.entries.len() >= self.capacity && !self.entries.contains_key(&key) {
            return expired;
        }
        self.entries.insert(key.clone(), (value, now));
        self.queue.push_back((now, key));
        if self.queue.len() > self.capacity.saturating_mul(2) {
            self.compact_queue();
        }
        expired
    }

    fn compact_queue(&mut self) {
        let entries = &self.entries;
        self.queue.retain(|(fetched, key)| {
            entries
                .get(key)
                .is_some_and(|(_, current)| *current == *fetched)
        });
    }

    fn remove(&mut self, key: &K) {
        // Stale queue entry is skipped lazily when it reaches the front.
        self.entries.remove(key);
    }

    fn remove_where(&mut self, predicate: impl Fn(&K) -> bool) {
        self.entries.retain(|key, _| !predicate(key));
    }

    /// Drops expired entries oldest first; stops at the first fresh entry.
    /// Each queue item is popped at most once (`O(1)` amortized). Returns
    /// how many entries it dropped (stale queue items are not entries).
    fn drop_expired(&mut self, now: Instant) -> u64 {
        let mut dropped = 0;
        while let Some((fetched, _)) = self.queue.front() {
            if self.fresh(*fetched, now) {
                break;
            }
            if let Some((fetched, key)) = self.queue.pop_front()
                && self
                    .entries
                    .get(&key)
                    .is_some_and(|(_, current)| *current == fetched)
            {
                self.entries.remove(&key);
                dropped += 1;
            }
        }
        dropped
    }

    fn fresh(&self, fetched: Instant, now: Instant) -> bool {
        now.saturating_duration_since(fetched) < self.ttl
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(found: usize, missing: usize) -> AuthLimits {
        AuthLimits {
            token_cache_ttl: Duration::from_secs(5),
            token_cache_entries: found,
            token_cache_misses: missing,
            ..AuthLimits::DEFAULT
        }
    }

    fn digest(n: usize) -> SecretDigest {
        SecretDigest::of(&n.to_string())
    }

    #[test]
    fn lookups_are_reused_until_their_time_to_live_ends() {
        let mut cache: DigestCache<u32> = DigestCache::from_limits(&limits(10, 10));
        let start = Instant::now();
        let (found, missing) = (digest(1), digest(2));
        cache.put(found, Some(42), start);
        cache.put(missing, None, start);
        let soon = start + Duration::from_secs(4);
        assert_eq!(cache.get(&found, soon), Some(Cached::Found(&42)));
        assert_eq!(cache.get(&missing, soon), Some(Cached::Missing));
        let late = start + Duration::from_secs(5);
        assert_eq!(cache.get(&found, late), None);
        assert_eq!(cache.get(&missing, late), None);
        assert_eq!(cache.get(&digest(3), start), None);
    }

    #[test]
    fn a_put_counts_the_entries_whose_time_to_live_ended() {
        let mut cache: DigestCache<u32> = DigestCache::from_limits(&limits(10, 10));
        let start = Instant::now();
        assert_eq!(cache.put(digest(1), Some(1), start), 0);
        assert_eq!(cache.put(digest(2), Some(2), start), 0);
        cache.invalidate(&digest(2));
        let late = start + Duration::from_secs(5);
        assert_eq!(
            cache.put(digest(3), Some(3), late),
            1,
            "an invalidated entry is no eviction"
        );
        assert_eq!(cache.put(digest(4), None, late), 0, "partitions apart");
    }

    #[test]
    fn refused_digests_never_push_out_found_entries() {
        let mut cache: DigestCache<u32> = DigestCache::from_limits(&limits(2, 2));
        let start = Instant::now();
        cache.put(digest(1), Some(1), start);
        cache.put(digest(2), Some(2), start);
        for n in 100..10_100 {
            cache.put(digest(n), None, start);
        }
        assert_eq!(cache.missing.entries.len(), 2);
        assert_eq!(cache.found.entries.len(), 2);
        assert_eq!(cache.get(&digest(1), start), Some(Cached::Found(&1)));
        assert_eq!(cache.get(&digest(2), start), Some(Cached::Found(&2)));
    }

    #[test]
    fn a_cache_full_of_fresh_entries_answers_new_lookups_uncached() {
        let capacity = 10_000;
        let mut cache: DigestCache<u32> = DigestCache::from_limits(&limits(capacity, capacity));
        let start = Instant::now();
        for n in 0..capacity {
            cache.put(digest(n), Some(1), start);
            cache.put(digest(capacity + n), None, start);
        }
        let soon = start + Duration::from_secs(1);
        cache.put(digest(3 * capacity), Some(1), soon);
        cache.put(digest(3 * capacity + 1), None, soon);
        assert_eq!(cache.get(&digest(3 * capacity), soon), None);
        assert_eq!(cache.get(&digest(3 * capacity + 1), soon), None);
        assert_eq!(cache.found.queue.len(), capacity);
        assert_eq!(cache.missing.queue.len(), capacity);
        let later = start + Duration::from_secs(5);
        cache.put(digest(3 * capacity), Some(1), later);
        assert_eq!(cache.found.entries.len(), 1);
        assert_eq!(
            cache.get(&digest(3 * capacity), later),
            Some(Cached::Found(&1))
        );
    }

    #[test]
    fn invalidate_evicts_immediately_and_supports_predicate() {
        let mut cache: DigestCache<u32, (SecretDigest, u8)> =
            DigestCache::from_limits(&limits(10, 10));
        let now = Instant::now();
        let d1 = digest(1);
        let d2 = digest(2);
        cache.put((d1, 1), Some(10), now);
        cache.put((d1, 2), None, now);
        cache.put((d2, 1), Some(20), now);

        cache.invalidate(&(d2, 1));
        assert_eq!(cache.get(&(d2, 1), now), None);

        cache.invalidate_where(|(d, _)| *d == d1);
        assert_eq!(cache.get(&(d1, 1), now), None);
        assert_eq!(cache.get(&(d1, 2), now), None);
    }
}
