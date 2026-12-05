//! Lookup tables over the left document, scoped by parent: the children of
//! an entry by digest, and the objects among them by "digest of all fields
//! but one" (to find objects that differ in one field).
//!
//! Go indexes by digest alone and filters by parent afterwards, so a value
//! repeated across the document (every `_type: span`) makes every lookup
//! scan all its occurrences. The differ only ever asks for children of a
//! known parent. Buckets keep their first entry inline, so the common
//! single-entry bucket allocates nothing beyond its table slot.
//!
//! "Differs in one field" lookups are capped: in an array of n objects that
//! all differ in one field (retargeted references), every object matches
//! every sibling, and searching them all makes the differ quadratic. A large
//! bucket yields only the [`NEIGHBOURS`] entries on each side of the
//! position asked about (`tests/it/scaling.rs` bounds the work).

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};

use super::digest::{Digest, PrefixHasher};
use super::list::HashList;

/// A digest scoped to the parent entry it occurs under (`None` for the root).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Scoped {
    parent: Option<usize>,
    digest: Digest,
}

impl Hash for Scoped {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let parent = self.parent.map_or(u64::MAX, |p| p as u64);
        self.digest.hash(state);
        state.write_u64(parent.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    }
}

/// "Differs in one field" buckets up to this size are searched in full.
const FULL_SEARCH: usize = 32;
/// Entries taken on each side of the asked position in a larger bucket.
const NEIGHBOURS: usize = 8;

/// Entries in document order: `first` is the lowest.
struct Bucket {
    first: usize,
    rest: Vec<usize>,
}

impl Bucket {
    fn push(&mut self, idx: usize) {
        if self.rest.last().copied().unwrap_or(self.first) != idx {
            self.rest.push(idx);
        }
    }

    fn len(&self) -> usize {
        1 + self.rest.len()
    }

    fn at(&self, position: usize) -> Option<usize> {
        match position {
            0 => Some(self.first),
            _ => self.rest.get(position - 1).copied(),
        }
    }

    /// All entries of a small bucket; of a large one, those nearest `idx`.
    fn near(&self, idx: usize) -> impl Iterator<Item = usize> + '_ {
        let len = self.len();
        let (from, to) = if len <= FULL_SEARCH {
            (0, len)
        } else {
            let at = if self.first >= idx {
                0
            } else {
                1 + self.rest.partition_point(|&entry| entry < idx)
            };
            (at.saturating_sub(NEIGHBOURS), (at + NEIGHBOURS).min(len))
        };
        (from..to).filter_map(|position| self.at(position))
    }
}

/// The non-empty, ordered entries of one bucket, with random access.
pub(crate) struct Matches<'i>(&'i Bucket);

impl Matches<'_> {
    pub(crate) fn first(&self) -> usize {
        self.0.first
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn get(&self, position: usize) -> Option<usize> {
        self.0.at(position)
    }
}

type ScopedMap = HashMap<Scoped, Bucket, BuildHasherDefault<PrefixHasher>>;

fn insert(map: &mut ScopedMap, key: Scoped, idx: usize) {
    map.entry(key)
        .and_modify(|bucket| bucket.push(idx))
        .or_insert(Bucket {
            first: idx,
            rest: Vec::new(),
        });
}

pub(crate) struct HashIndex {
    by_digest: ScopedMap,
    /// Objects by the XOR of their field digests minus one field. XOR
    /// keys can collide (two different field sets, or shared digests,
    /// whose pair numbers fill only 64 bits, XOR to the same key): a
    /// collision only adds a candidate object, whose fields are then
    /// matched by their own digests, so it costs work, never correctness.
    by_xor: ScopedMap,
}

impl HashIndex {
    pub(crate) fn new(list: &HashList<'_>) -> Self {
        let len = list.entries.len();
        let mut by_digest = ScopedMap::with_capacity_and_hasher(len, BuildHasherDefault::default());
        let mut by_xor = ScopedMap::default();

        for (idx, entry) in list.entries.iter().enumerate() {
            let parent = entry.parent;
            let digest = entry.digest;
            insert(&mut by_digest, Scoped { parent, digest }, idx);

            if entry.xor.is_zero() {
                continue;
            }
            for child in list.children(idx) {
                let digest = entry.xor.xor(list.entry(child).digest);
                insert(&mut by_xor, Scoped { parent, digest }, idx);
            }
        }

        Self { by_digest, by_xor }
    }

    /// Children of `parent` whose value has this digest, in document order
    /// (ascending element index or sorted key order), if there are any.
    ///
    /// Complexity: O(1) expected.
    pub(crate) fn children_with_digest(
        &self,
        parent: usize,
        digest: Digest,
    ) -> Option<Matches<'_>> {
        let key = Scoped {
            parent: Some(parent),
            digest,
        };
        self.by_digest.get(&key).map(Matches)
    }

    /// Objects under `parent` (`None`: the root) whose fields, minus one,
    /// XOR to this digest: all of them, or, if there are many, those
    /// nearest left entry `near` in document order.
    pub(crate) fn objects_with_xor(
        &self,
        parent: Option<usize>,
        digest: Digest,
        near: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        self.by_xor
            .get(&Scoped { parent, digest })
            .into_iter()
            .flat_map(move |bucket| bucket.near(near))
    }
}
