//! The hash index of one join term (`eval::join`): for each equality key
//! a document's value has, the positions of those documents in the
//! domain, ascending.
//!
//! **Keys.** A value is keyed by the hash of its [`EqKey`], the key two
//! values share exactly when GROQ `==` holds: the document's own text is
//! hashed in place, never copied, and the index stores only the 64-bit
//! hash. Two keys whose hashes collide share a run; that only adds
//! candidates, and every candidate is tested with the whole predicate.
//! The hasher is foldhash, seeded at random per evaluation: documents are
//! user data, and a fixed seed would let them be written to collide. The
//! maps key on that hash and do not hash it again.
//!
//! **Layout.** Compressed rows: one ascending run of positions per key in
//! one array, found through a map from the hash to its run, the documents
//! with no key (`others`) a run at the end. Built by a counting sort in
//! `O(n + k)` for `n` entries and `k` keys; a lookup is one hash and
//! returns a borrowed slice, with no allocation.

use std::ops::Range;

use foldhash::fast::RandomState;

use crate::eval::Evaluator;
use crate::semantics::{ByHash, EqKey};
use crate::source::DocumentSource;
use crate::value::Value;

/// Something built at most once per evaluation.
#[derive(Debug, Default)]
pub(super) enum Built<T> {
    #[default]
    Unbuilt,
    Ready(T),
    /// Never fits the index allowance (or past `u32` positions): the
    /// filter does without it.
    Unavailable,
}

/// A value's equality key, hashed, and the bytes hashing it read;
/// `None` for a value nothing is equal to (an array, an object, a path).
pub(super) fn keyed(hasher: &RandomState, value: &Value) -> Option<(u64, usize)> {
    EqKey::of(value).map(|key| key.hashed(hasher))
}

/// The hashed equality key of the string `text` (as [`keyed`] gives it
/// for a string value).
pub(super) fn text_key(hasher: &RandomState, text: &str) -> u64 {
    EqKey::String(text).hashed(hasher).0
}

/// The documents of a domain by the keys of one value.
#[derive(Debug, Default)]
pub(super) struct KeyIndex {
    runs: ByHash<Range<u32>>,
    positions: Box<[u32]>,
    others: Range<u32>,
}

impl KeyIndex {
    /// The run of the documents with the key hashed to `hash`. `O(1)`.
    pub(super) fn get(&self, hash: u64) -> Range<u32> {
        self.runs.get(&hash).cloned().unwrap_or(0..0)
    }

    /// The run of the documents with no key (`KeyTest::Contains`: a value
    /// that is not an array).
    pub(super) fn others(&self) -> Range<u32> {
        self.others.clone()
    }

    /// The positions of `run`, ascending.
    pub(super) fn slice(&self, run: Range<u32>) -> &[u32] {
        &self.positions[run.start as usize..run.end as usize]
    }
}

/// Bytes an index holds per entry at its peak (`Grouping::finish`): the
/// `(key id, position)` pair while grouping, counted twice for the slack a
/// doubling `Vec` leaves, and the position in its run (allocated exactly).
pub(super) const ENTRY_BYTES: u64 = (2 * size_of::<(u32, u32)>() + size_of::<u32>()) as u64;

/// Bytes an index holds per distinct key: its slots in the grouping map
/// and in the run map (Swiss tables, at most 7/8 full and doubling as they
/// grow: counted twice), its last position and its two counting-sort
/// offsets.
pub(super) const KEY_BYTES: u64 =
    (2 * (size_of::<(u64, u32)>() + size_of::<(u64, Range<u32>)>()) + 3 * size_of::<u32>()) as u64;

/// The index memory a build reserved so far, given back when it does not
/// finish.
#[derive(Default)]
pub(super) struct Reservation(u64);

impl Reservation {
    /// Takes `count` more bytes; when they do not fit, the least a whole
    /// build needs: what it took, and more than is left.
    pub(super) fn take<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        count: u64,
    ) -> Result<(), Refused> {
        let allowance = &mut ev.join().index_allowance;
        if allowance.reserve(count) {
            self.0 += count;
            return Ok(());
        }
        let need = self.0.saturating_add(allowance.left()).saturating_add(1);
        Err(Refused::Memory { need })
    }

    /// Gives back everything taken: the build did not finish.
    pub(super) fn release<S: DocumentSource + ?Sized>(self, ev: &mut Evaluator<'_, S>) {
        ev.join().index_allowance.give_back(self.0);
    }
}

/// Why a build refused an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// It did not fit the index allowance; a whole build needs at least
    /// `need` bytes of it.
    Memory { need: u64 },
    /// One more entry, or one more key id, would not fit `u32`: the
    /// index's positions and key ids are `u32`. Unreachable within any
    /// memory limit (the entries alone would hold more than 80 GB), and
    /// final when reached.
    Positions,
}

/// Entries grouped by key in position order: the counting sort's input.
#[derive(Default)]
pub(super) struct Grouping {
    ids: ByHash<u32>,
    /// The last position added under each key id: one entry per document.
    last: Vec<u32>,
    entries: Vec<(u32, u32)>,
    others: Vec<u32>,
}

impl Grouping {
    /// Adds `position` under `hash` (positions come in ascending order; a
    /// repeat for the same document is dropped), reserving [`ENTRY_BYTES`]
    /// per entry and [`KEY_BYTES`] per new key first. The caller charges
    /// the work (`record`). `O(1)` amortised.
    pub(super) fn add<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        reserved: &mut Reservation,
        hash: u64,
        position: u32,
    ) -> Result<(), Refused> {
        if !self.has_room() {
            return Err(Refused::Positions);
        }
        let id = if let Some(&id) = self.ids.get(&hash) {
            if self.last[id as usize] == position {
                return Ok(());
            }
            id
        } else {
            // Past `u32` key ids: the typed outcome, not a failure.
            let Ok(id) = u32::try_from(self.ids.len()) else {
                return Err(Refused::Positions);
            };
            reserved.take(ev, KEY_BYTES)?;
            self.ids.insert(hash, id);
            self.last.push(position);
            id
        };
        reserved.take(ev, ENTRY_BYTES)?;
        self.last[id as usize] = position;
        self.entries.push((id, position));
        Ok(())
    }

    /// Adds `position` to the documents with no key, reserving
    /// [`ENTRY_BYTES`] first.
    pub(super) fn add_other<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        reserved: &mut Reservation,
        position: u32,
    ) -> Result<(), Refused> {
        if !self.has_room() {
            return Err(Refused::Positions);
        }
        reserved.take(ev, ENTRY_BYTES)?;
        self.others.push(position);
        Ok(())
    }

    /// Whether one more entry keeps every position of the index within
    /// `u32` (a document may have many keys: references).
    fn has_room(&self) -> bool {
        self.entries.len() + self.others.len() < u32::MAX as usize
    }

    /// The index: runs laid out by key id, positions ascending within a
    /// run, the others last. `O(entries + keys)`. `None` only past `u32`
    /// positions, which [`Self::has_room`] refuses first.
    pub(super) fn finish(self) -> Option<KeyIndex> {
        let mut starts = vec![0_u32; self.ids.len() + 1];
        for &(id, _) in &self.entries {
            starts[id as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut next = starts.clone();
        let mut positions = Vec::with_capacity(self.entries.len() + self.others.len());
        positions.resize(self.entries.len(), 0_u32);
        for (id, position) in self.entries {
            positions[next[id as usize] as usize] = position;
            next[id as usize] += 1;
        }
        let keyed = u32::try_from(positions.len()).ok()?;
        positions.extend_from_slice(&self.others);
        let end = u32::try_from(positions.len()).ok()?;
        let runs = self
            .ids
            .into_iter()
            .map(|(hash, id)| (hash, starts[id as usize]..starts[id as usize + 1]))
            .collect();
        Some(KeyIndex {
            runs,
            positions: positions.into(),
            others: keyed..end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Refused, Reservation};
    use crate::eval::{EvalContext, Evaluator};
    use crate::source::MemorySource;
    use crate::value::DateTime;

    #[test]
    fn a_refused_reservation_needs_more_than_it_took_and_was_left() {
        let source = MemorySource::default();
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits.memory.join = 100;
        let mut ev = Evaluator::new(&source, &cx);
        // Someone else holds 20 bytes.
        assert!(ev.join().index_allowance.reserve(20));
        let mut reserved = Reservation::default();
        assert_eq!(reserved.take(&mut ev, 30), Ok(()));
        let (taken, left, count) = (30, 50, 80);
        let Err(Refused::Memory { need }) = reserved.take(&mut ev, count) else {
            panic!("80 bytes fit where 50 are left");
        };
        assert_eq!(need, taken + left + 1);
        assert!(need <= taken + count);
        // A refusal takes nothing.
        assert_eq!(ev.join().index_allowance.left(), left);
    }
}
