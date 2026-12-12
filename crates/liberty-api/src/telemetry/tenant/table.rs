//! [`TenantTable`]: the admitted (project, dataset) pairs, at most `cap`,
//! read on every request and written only to admit a pair.
//!
//! Exact per pair, unlike a count-min estimator (pingora
//! `pingora-limits/src/inflight.rs`): a series name must not collide. The
//! table never shrinks, which makes a lock-free read simple without a new
//! dependency: an open-addressing table of `OnceLock` slots (linear
//! probing, at most half full), each slot written once. A lookup is one
//! `SipHash` and a short probe of acquire loads, `O(1)` expected, no lock
//! and no shared write (an `RwLock` read still writes its reader count:
//! eight threads on one pair took about 40× longer). Admissions are serialised by a
//! mutex, which also interns names; a success past the cap returns
//! `Overflow` from the counter alone, without the mutex, since the count
//! never falls.
//!
//! Memory: `2 × cap` slots of about 40 bytes (80 KiB at the default 1,024) and
//! the interned names, each leaked once for the life of the process: at
//! most `cap` project ids and `cap` dataset names, so at most `cap × (32 +
//! 65)` bytes (97 KiB at 1,024).

use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use liberty_core::{DatasetName, ProjectId};

use super::{Completion, TenantAttribution};

/// The admitted pairs, at most `cap`.
pub(in crate::telemetry) struct TenantTable {
    cap: usize,
    /// A power of two, at least `2 × cap`, so a probe always ends at an
    /// empty slot.
    slots: Box<[OnceLock<Pair>]>,
    /// Keyed `SipHash`: pair names come from clients.
    hasher: RandomState,
    /// Pairs admitted; never falls, so `>= cap` is final.
    admitted: AtomicUsize,
    /// Held to admit a pair; the interned names.
    names: Mutex<HashSet<&'static str>>,
}

/// An admitted pair, by interned names.
#[derive(Debug, Clone, Copy)]
struct Pair {
    project: &'static str,
    dataset: Option<&'static str>,
}

/// A lookup key: the pair as the request names it, and its hash.
struct Key<'a> {
    project: &'a str,
    dataset: Option<&'a str>,
    hash: u64,
}

impl TenantTable {
    pub(in crate::telemetry) fn new(cap: usize) -> Self {
        let slots = cap.saturating_mul(2).max(1).next_power_of_two();
        Self {
            cap,
            slots: (0..slots).map(|_| OnceLock::new()).collect(),
            hasher: RandomState::new(),
            admitted: AtomicUsize::new(0),
            names: Mutex::new(HashSet::new()),
        }
    }

    /// The attribution of a request on (`project`, `dataset`) that
    /// completed as `completion`, admitting the pair on a success while
    /// there is room. Takes the mutex only to admit a new pair.
    pub(in crate::telemetry) fn attribute(
        &self,
        project: &ProjectId,
        dataset: Option<&DatasetName>,
        completion: Completion,
    ) -> TenantAttribution {
        let key = self.key(project.as_str(), dataset.map(DatasetName::as_str));
        if let Some(pair) = self.find(&key) {
            return pair.into();
        }
        match completion {
            Completion::Failure => TenantAttribution::Unresolved,
            Completion::Success if self.is_full() => TenantAttribution::Overflow,
            Completion::Success => self.admit(&key),
        }
    }

    /// The attribution of the admitted pair (`project`, `dataset`), named
    /// as a request sends it; `None` when it is not admitted. Never
    /// admits, never locks.
    pub(in crate::telemetry) fn admitted(
        &self,
        project: &str,
        dataset: Option<&str>,
    ) -> Option<TenantAttribution> {
        self.find(&self.key(project, dataset))
            .map(TenantAttribution::from)
    }

    fn key<'a>(&self, project: &'a str, dataset: Option<&'a str>) -> Key<'a> {
        Key {
            project,
            dataset,
            hash: self.hasher.hash_one((project, dataset)),
        }
    }

    fn is_full(&self) -> bool {
        self.admitted.load(Ordering::Acquire) >= self.cap
    }

    /// The admitted pair `key` names. An empty slot ends the probe: slots
    /// are never emptied, and an admission in flight is found by `admit`'s
    /// second look. Ends: at most `cap` of the `2 × cap` slots are taken.
    fn find(&self, key: &Key<'_>) -> Option<Pair> {
        let mut at = self.home(key.hash);
        loop {
            let pair = self.slots[at].get()?;
            if pair.project == key.project && pair.dataset == key.dataset {
                return Some(*pair);
            }
            at = self.next(at);
        }
    }

    /// The first empty slot of `hash`'s probe. Ends, as `find` does.
    fn vacant(&self, hash: u64) -> &OnceLock<Pair> {
        let mut at = self.home(hash);
        while self.slots[at].get().is_some() {
            at = self.next(at);
        }
        &self.slots[at]
    }

    /// Where `hash`'s probe starts.
    fn home(&self, hash: u64) -> usize {
        // On a 32-bit target the cast keeps the low bits, all the mask uses.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the mask keeps the low bits"
        )]
        let hash = hash as usize;
        hash & (self.slots.len() - 1)
    }

    /// The slot after `at`, wrapping.
    fn next(&self, at: usize) -> usize {
        (at + 1) & (self.slots.len() - 1)
    }

    fn admit(&self, key: &Key<'_>) -> TenantAttribution {
        // A panic while holding the lock (an allocation failure) leaves
        // the names consistent: an insert is one call. Keep using it.
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        // Another request may have admitted the pair, or filled the
        // table, since the lock-free look.
        if let Some(pair) = self.find(key) {
            return pair.into();
        }
        if self.is_full() {
            return TenantAttribution::Overflow;
        }
        let pair = Pair {
            project: intern(&mut names, key.project),
            dataset: key.dataset.map(|dataset| intern(&mut names, dataset)),
        };
        // Admissions are serialised, so the first empty slot stays empty
        // until this one write.
        self.vacant(key.hash).get_or_init(|| pair);
        self.admitted.fetch_add(1, Ordering::Release);
        pair.into()
    }
}

/// `name`, leaked once and shared by every pair that names it.
fn intern(names: &mut HashSet<&'static str>, name: &str) -> &'static str {
    if let Some(interned) = names.get(name) {
        return interned;
    }
    let interned: &'static str = Box::leak(name.into());
    names.insert(interned);
    interned
}

impl From<Pair> for TenantAttribution {
    fn from(pair: Pair) -> Self {
        Self::Admitted {
            project: pair.project,
            dataset: pair.dataset,
        }
    }
}

impl fmt::Debug for TenantTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantTable")
            .field("cap", &self.cap)
            .field("admitted", &self.admitted.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
