//! The slots of one evaluation and the cache share they draw on.

use std::sync::Arc;

use crate::eval::charge::Share;
use crate::value::Value;

/// What one slot holds.
#[derive(Clone, Debug, Default)]
pub(super) enum Slot {
    /// Not used yet.
    #[default]
    Empty,
    /// Streamed once, unbuffered; the next streamed use buffers.
    Seen,
    /// Built by an evaluated use.
    Evaluated {
        value: Value,
        /// The live outputs the build left.
        size: u64,
        /// The steps the build took.
        steps: u64,
    },
    /// Built by a streamed use that ran to its end.
    Streamed {
        items: Arc<[Value]>,
        /// The total charge by the time each element is handed out.
        charges: Arc<[u64]>,
    },
    /// Over the cache allowance: every use evaluates the node.
    Unshared,
}

/// The slots of one evaluation, by `Shared` slot number, and the cache
/// allowance they share.
#[derive(Debug)]
pub(crate) struct Slots {
    states: Vec<Slot>,
    /// Bytes the cache may still hold.
    allowance: Share,
}

impl Slots {
    /// No slot built; the cache may hold `allowance` bytes in all.
    pub(crate) fn new(allowance: u64) -> Self {
        Self {
            states: Vec::new(),
            allowance: Share::new(allowance),
        }
    }

    pub(super) fn get(&self, slot: usize) -> Slot {
        self.states.get(slot).cloned().unwrap_or_default()
    }

    /// The value an evaluated use built for `slot`, if any: for a reader
    /// that hands none of it out (`nodes::operator::member`).
    pub(in crate::eval) fn built(&self, slot: usize) -> Option<&Value> {
        match self.states.get(slot)? {
            Slot::Evaluated { value, .. } => Some(value),
            _ => None,
        }
    }

    pub(super) fn set(&mut self, slot: usize, state: Slot) {
        if self.states.len() <= slot {
            self.states.resize(slot + 1, Slot::Empty);
        }
        self.states[slot] = state;
    }

    /// Takes `count` bytes of the allowance; `false`, taking nothing, when
    /// fewer are left.
    pub(in crate::eval) fn reserve(&mut self, count: u64) -> bool {
        self.allowance.reserve(count)
    }

    /// Returns `count` reserved bytes to the allowance.
    pub(in crate::eval) fn give_back(&mut self, count: u64) {
        self.allowance.give_back(count);
    }

    /// The bytes the cache may still hold.
    #[cfg(test)]
    pub(in crate::eval) fn left(&self) -> u64 {
        self.allowance.left()
    }
}

#[cfg(test)]
mod tests {
    use super::Slots;

    #[test]
    fn the_allowance_is_shared_by_all_slots() {
        let mut slots = Slots::new(10);
        assert!(slots.reserve(6));
        assert!(!slots.reserve(5), "6 + 5 values exceed an allowance of 10");
        assert!(slots.reserve(4));
        assert!(!slots.reserve(1));
        slots.give_back(4);
        assert!(slots.reserve(4));
    }

    #[test]
    fn a_zero_allowance_caches_nothing() {
        let mut slots = Slots::new(0);
        assert!(!slots.reserve(1));
        assert!(slots.reserve(0));
    }
}
