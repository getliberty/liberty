//! The per-site membership cache. Build only when previous scans have
//! paid for the hash work and the evaluator can reserve the memory.

use std::collections::HashMap;
use std::sync::Arc;

use foldhash::fast::RandomState;

use super::Site;
use crate::eval::Evaluator;
use crate::semantics::{Equality, MemberSet};
use crate::source::DocumentSource;
use crate::value::Value;

/// What one membership site remembers of the arrays it met.
#[derive(Debug)]
pub(super) enum Remembered {
    /// The last array, held (so no other array can take its address),
    /// and the credit the scans at this site left for a build.
    Seen { items: Arc<[Value]>, credit: u64 },
    /// The set of the last array (holding it) and the cache bytes it
    /// took.
    Built { set: MemberSet, reserved: u64 },
    /// The last array's set did not fit or could not be built: scan it.
    Refused { items: Arc<[Value]> },
}

/// The sets of one evaluation, by [`Site`].
#[derive(Debug, Default)]
pub(crate) struct Members {
    pub(super) sites: HashMap<Site, Remembered, RandomState>,
}

/// How to handle a cache miss.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Use {
    /// Build the set (its credit covers `cost`), then probe.
    Build,
    Scan,
}

impl Members {
    /// On a cache miss, decide whether to build or scan. The
    /// cache bytes a replaced set held are added to `released`.
    pub(super) fn meet(
        &mut self,
        site: Site,
        items: &Arc<[Value]>,
        cost: impl FnOnce() -> u64,
        released: &mut u64,
    ) -> Use {
        let entry = self.sites.entry(site).or_insert_with(|| Remembered::Seen {
            items: Arc::clone(items),
            credit: 0,
        });
        let same = |held: &Arc<[Value]>| Arc::ptr_eq(held, items);
        match entry {
            Remembered::Seen {
                items: held,
                credit,
            } if same(held) => {
                // First encounter must scan. Computing the build cost
                // would itself walk the array before any credit was earned.
                if *credit == 0 {
                    return Use::Scan;
                }
                let cost = cost();
                if *credit >= cost {
                    *credit -= cost;
                    Use::Build
                } else {
                    Use::Scan
                }
            }
            Remembered::Refused { items: held } if same(held) => Use::Scan,
            Remembered::Seen { items: held, .. } => {
                *held = Arc::clone(items);
                Use::Scan
            }
            Remembered::Built { reserved, .. } => {
                *released += *reserved;
                *entry = Remembered::Seen {
                    items: Arc::clone(items),
                    credit: 0,
                };
                Use::Scan
            }
            Remembered::Refused { .. } => {
                *entry = Remembered::Seen {
                    items: Arc::clone(items),
                    credit: 0,
                };
                Use::Scan
            }
        }
    }

    /// Adds what a scan at `site` was charged to its credit.
    pub(super) fn credit(&mut self, site: Site, units: u64) {
        if let Some(Remembered::Seen { credit, .. }) = self.sites.get_mut(&site) {
            *credit = credit.saturating_add(units);
        }
    }

    /// The set `site` holds when it is the set of the array at `address`
    /// under `equality`.
    pub(super) fn built(
        &self,
        site: Site,
        address: usize,
        equality: Equality,
    ) -> Option<&MemberSet> {
        match self.sites.get(&site) {
            Some(Remembered::Built { set, .. })
                if set.address() == address && set.equality() == equality =>
            {
                Some(set)
            }
            _ => None,
        }
    }
}

/// The cache bytes a set over `len` elements takes.
pub(super) fn set_bytes(len: usize) -> u64 {
    (len as u64).saturating_mul(MemberSet::ENTRY_BYTES)
}

/// Builds the set of `items` for `site` within the allowance (its hashing
/// already paid from credit); remembers a refusal otherwise. Whether it
/// was built.
pub(super) fn build<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    site: Site,
    equality: Equality,
    items: &Arc<[Value]>,
) -> bool {
    let reserved = set_bytes(items.len());
    let set = if ev.slots().reserve(reserved) {
        let set = MemberSet::build(Arc::clone(items), equality);
        if set.is_none() {
            ev.slots().give_back(reserved);
        }
        set
    } else {
        None
    };
    let (remembered, built) = match set {
        Some(set) => (Remembered::Built { set, reserved }, true),
        None => (
            Remembered::Refused {
                items: Arc::clone(items),
            },
            false,
        ),
    };
    ev.members().sites.insert(site, remembered);
    built
}
