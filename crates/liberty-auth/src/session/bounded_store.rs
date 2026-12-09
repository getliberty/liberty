//! Bounded keyed [`StateStore`] for [`FailureThrottle`](super::FailureThrottle).
//!
//! Strictly caps tracked keys at `max_entries` using a `HashMap` paired with a
//! min-heap ordered by GCRA Theoretical Arrival Time (TAT). Evicting on a flood
//! of unknown keys is `O(log M)` amortized (never `O(N)` per call): expired
//! entries (`tat <= now`) sit at the top of the min-heap and are evicted first,
//! followed by the lowest-TAT (fewest-strike / soonest-to-expire) live entry,
//! so random spray traffic evicts itself and never evicts an actively attacked
//! account or address. Human review: auth.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};
use std::hash::Hash;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::sync::lock;
use governor::Quota;
use governor::clock::{Clock, QuantaClock, QuantaInstant, Reference};
use governor::nanos::Nanos;
use governor::state::StateStore;

/// Clock wrapper over `QuantaClock` that captures the exact origin instant
/// `governor::RateLimiter::new` reads for its `start` field, ensuring read-only
/// TAT checks share the identical nanosecond reference with `governor`.
#[derive(Clone, Debug)]
pub(super) struct AnchoredClock {
    inner: QuantaClock,
    origin: Arc<OnceLock<QuantaInstant>>,
}

impl AnchoredClock {
    pub(super) fn new() -> Self {
        Self {
            inner: QuantaClock::default(),
            origin: Arc::new(OnceLock::new()),
        }
    }

    /// Current timestamp relative to the `RateLimiter`'s `start` instant.
    pub(super) fn now_nanos(&self) -> Nanos {
        let now = self.inner.now();
        let origin = *self.origin.get_or_init(|| now);
        now.duration_since(origin)
    }
}

impl Clock for AnchoredClock {
    type Instant = QuantaInstant;

    fn now(&self) -> Self::Instant {
        let now = self.inner.now();
        self.origin.get_or_init(|| now);
        now
    }
}

/// Min-heap item ordered strictly by `(tat, generation)` so `K` only needs
/// `Hash + Eq + Clone`.
struct HeapEntry<K> {
    tat: Nanos,
    generation: u64,
    key: K,
}

impl<K> PartialEq for HeapEntry<K> {
    fn eq(&self, other: &Self) -> bool {
        self.tat == other.tat && self.generation == other.generation
    }
}

impl<K> Eq for HeapEntry<K> {}

impl<K> PartialOrd for HeapEntry<K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<K> Ord for HeapEntry<K> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.tat
            .cmp(&other.tat)
            .then_with(|| self.generation.cmp(&other.generation))
    }
}

struct BoundedInner<K> {
    entries: HashMap<K, (Nanos, u64)>,
    /// Min-heap ordered by earliest TAT first. Stale entries (superseded by a
    /// newer `generation` or evicted) are skipped lazily on pop and compacted
    /// whenever heap length exceeds `2 * max_entries`.
    by_tat: BinaryHeap<Reverse<HeapEntry<K>>>,
    next_gen: u64,
    max_entries: usize,
}

impl<K: Hash + Eq + Clone> BoundedInner<K> {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            by_tat: BinaryHeap::new(),
            next_gen: 0,
            max_entries: max_entries.max(1),
        }
    }

    fn record(&mut self, key: &K, tat: Nanos) {
        if !self.entries.contains_key(key) && self.entries.len() >= self.max_entries {
            self.evict_earliest();
        }
        let generation = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1);
        self.entries.insert(key.clone(), (tat, generation));
        self.by_tat.push(Reverse(HeapEntry {
            tat,
            generation,
            key: key.clone(),
        }));
        if self.by_tat.len() > self.max_entries.saturating_mul(2) {
            self.compact_heap();
        }
    }

    /// Removes the live entry with the earliest TAT in `O(log M)` amortized.
    fn evict_earliest(&mut self) {
        while let Some(Reverse(entry)) = self.by_tat.pop() {
            if self
                .entries
                .get(&entry.key)
                .is_some_and(|&(tat, generation)| {
                    tat == entry.tat && generation == entry.generation
                })
            {
                self.entries.remove(&entry.key);
                return;
            }
        }
    }

    /// Drops every entry whose TAT is at or before `now` (`O(expired log M)`).
    fn prune_expired(&mut self, now: Nanos) {
        while let Some(Reverse(top)) = self.by_tat.peek() {
            let live = self
                .entries
                .get(&top.key)
                .is_some_and(|&(tat, generation)| tat == top.tat && generation == top.generation);
            if !live {
                self.by_tat.pop();
                continue;
            }
            if top.tat > now {
                break;
            }
            if let Some(Reverse(expired)) = self.by_tat.pop() {
                self.entries.remove(&expired.key);
            }
        }
    }

    fn compact_heap(&mut self) {
        self.by_tat.clear();
        for (key, &(tat, generation)) in &self.entries {
            self.by_tat.push(Reverse(HeapEntry {
                tat,
                generation,
                key: key.clone(),
            }));
        }
    }
}

/// Strictly bounded keyed GCRA state store shared between `governor`'s
/// `RateLimiter` (mutating on `record_failure`) and [`FailureThrottle::check`]
/// (read-only TAT inspection).
#[derive(Clone)]
pub(super) struct BoundedKeyedStateStore<K> {
    inner: Arc<Mutex<BoundedInner<K>>>,
}

impl<K: Hash + Eq + Clone> BoundedKeyedStateStore<K> {
    pub(super) fn new(max_entries: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BoundedInner::new(max_entries))),
        }
    }

    /// Read-only GCRA wait check matching `governor::Gcra::test_and_update`:
    /// returns `Some(retry_after)` if `key` is currently throttled at `now`,
    /// or `None` if a call at `now` would be admitted. Never modifies state.
    pub(super) fn read_only_wait(&self, key: &K, quota: Quota, now: Nanos) -> Option<Duration> {
        let tat = {
            let guard = lock(&self.inner);
            guard.entries.get(key).map(|&(tat, _)| tat)
        }?;
        let t = quota.replenish_interval().max(Duration::from_nanos(1));
        let t_nanos = Nanos::from(t);
        let tau = t_nanos * u64::from(quota.burst_size().get() - 1);
        let earliest_time = tat.saturating_sub(tau);
        if now < earliest_time {
            let wait_nanos = earliest_time.as_u64().saturating_sub(now.as_u64());
            Some(Duration::from_nanos(wait_nanos.max(1)))
        } else {
            None
        }
    }

    /// Removes entries whose TAT has passed `now`.
    pub(super) fn retain_recent(&self, now: Nanos) {
        lock(&self.inner).prune_expired(now);
    }

    /// Number of currently tracked keys (always `<= max_entries`).
    pub(super) fn len(&self) -> usize {
        lock(&self.inner).entries.len()
    }
}

impl<K: Hash + Eq + Clone> StateStore for BoundedKeyedStateStore<K> {
    type Key = K;

    fn measure_and_replace<T, F, E>(&self, key: &Self::Key, f: F) -> Result<T, E>
    where
        F: Fn(Option<Nanos>) -> Result<(T, Nanos), E>,
    {
        let mut guard = lock(&self.inner);
        let current = guard.entries.get(key).map(|&(tat, _)| tat);
        let (outcome, new_tat) = f(current)?;
        guard.record(key, new_tat);
        Ok(outcome)
    }
}
