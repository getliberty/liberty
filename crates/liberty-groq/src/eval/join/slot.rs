//! What one `Indexed` slot built and saved, and when it records its
//! domain and its term index: the transitions of each build's state
//! (`scan` runs the passes).

use std::sync::Arc;

use super::index::{Built, ENTRY_BYTES, KeyIndex};
use super::record::Stop;
use super::state::{Domain, Join, Room};

/// What one `Indexed` slot built, and the steps it saved.
#[derive(Debug, Default)]
pub(super) struct Slot {
    /// Steps the scan would have charged that this slot did not, less
    /// the work it added: what it may still spend (`scan`, "Cost").
    pub(super) credit: u64,
    pub(super) domain: Attempt<Arc<Domain>>,
    pub(super) index: Attempt<Arc<KeyIndex>>,
    /// The credit a term index is expected to take: recording starts
    /// once the slot has it.
    pub(super) index_cost: u64,
}

/// One thing a slot builds at most once (its domain, its term index),
/// and what it learned about the room a build needs.
#[derive(Debug, Default)]
pub(super) struct Attempt<T> {
    pub(super) built: Built<T>,
    /// A lower bound on the index-allowance bytes a whole build needs,
    /// learned from builds that ran out of it; it never decreases. A build
    /// starts again only once that much is left, and is given up only
    /// when it is more than the whole allowance.
    pub(super) room: u64,
}

impl<T> Attempt<T> {
    /// Whether this evaluation builds it, expecting to need `bytes`: it is
    /// unbuilt and its room (the larger of `bytes` and the learned bound)
    /// is free now. Room above the whole allowance gives it up; room taken
    /// for now leaves it to a later evaluation, so whether a filter gets
    /// its build never depends on what others hold while it is first
    /// considered. `O(1)`.
    fn starts(&mut self, join: &Join, bytes: u64) -> bool {
        if !matches!(self.built, Built::Unbuilt) {
            return false;
        }
        match join.room(bytes.max(self.room)) {
            Room::Free => true,
            Room::Never => {
                self.built = Built::Unavailable;
                false
            }
            Room::Taken => false,
        }
    }

    /// What a build left: the value, or why it stopped.
    fn ended(&mut self, built: Result<T, Stop>) {
        match built {
            Ok(value) => self.built = Built::Ready(value),
            // Built again once `need` is left, unless it never is. A later
            // build may report less (it ran beside other reservations):
            // the bound only grows.
            Err(Stop::Memory { need }) => self.room = self.room.max(need),
            Err(Stop::Positions) => self.built = Built::Unavailable,
            // Built again by a later evaluation (the slot keeps the credit
            // a whole build takes, `Slot::recorded`).
            Err(Stop::Sink | Stop::Credit(_)) => {}
        }
    }
}

impl Slot {
    /// Whether this evaluation records the domain (`scan`'s first pass).
    /// `O(1)`.
    pub(super) fn records_domain(&mut self, join: &Join) -> bool {
        self.domain.starts(join, 0)
    }

    /// What a domain recording left.
    pub(super) fn recorded_domain(&mut self, built: Result<Arc<Domain>, Stop>) {
        self.domain.ended(built);
    }

    /// Whether this evaluation records the term index over a domain of
    /// `documents`: the slot has the credit it is expected to take, and
    /// the room its entries need is free ([`Attempt`]). `O(1)`.
    pub(super) fn records_index(&mut self, join: &Join, documents: usize) -> bool {
        if self.credit < self.index_cost {
            return false;
        }
        let entries = (documents as u64).saturating_mul(ENTRY_BYTES);
        self.index.starts(join, entries)
    }

    /// What a recording of the term index left: the index, or why it
    /// stopped.
    pub(super) fn recorded(&mut self, built: Result<Arc<KeyIndex>, Stop>) {
        if let Err(Stop::Credit(whole)) = built {
            self.index_cost = whole;
        }
        self.index.ended(built);
    }
}

#[cfg(test)]
mod tests {
    use super::{Attempt, Slot};
    use crate::eval::join::index::Built;
    use crate::eval::join::record::Stop;
    use crate::eval::join::state::Join;

    #[test]
    fn a_later_memory_stop_never_lowers_the_room_bound() {
        let mut slot = Slot::default();
        slot.recorded(Err(Stop::Memory { need: 500 }));
        slot.recorded(Err(Stop::Memory { need: 300 }));
        assert_eq!(slot.index.room, 500);
        assert!(matches!(slot.index.built, Built::Unbuilt));
    }

    #[test]
    fn room_taken_for_now_leaves_the_build_unbuilt() {
        let mut join = Join::new(1_000);
        assert!(join.index_allowance.reserve(900));
        let mut attempt = Attempt::<()> {
            room: 500,
            ..Attempt::default()
        };
        assert!(!attempt.starts(&join, 10));
        assert!(matches!(attempt.built, Built::Unbuilt));
        join.index_allowance.give_back(900);
        assert!(attempt.starts(&join, 10));
    }

    #[test]
    fn room_past_the_whole_allowance_gives_the_build_up() {
        let join = Join::new(1_000);
        let mut attempt = Attempt::<()> {
            room: 1_001,
            ..Attempt::default()
        };
        assert!(!attempt.starts(&join, 10));
        assert!(matches!(attempt.built, Built::Unavailable));
    }

    #[test]
    fn a_domain_that_ran_out_is_recorded_again_once_its_room_is_free() {
        let mut join = Join::new(1_000);
        let mut slot = Slot::default();
        assert!(slot.records_domain(&join));
        slot.recorded_domain(Err(Stop::Memory { need: 600 }));
        assert!(join.index_allowance.reserve(500));
        assert!(!slot.records_domain(&join));
        join.index_allowance.give_back(500);
        assert!(slot.records_domain(&join));
        slot.recorded_domain(Err(Stop::Memory { need: 1_001 }));
        assert!(!slot.records_domain(&join));
        assert!(matches!(slot.domain.built, Built::Unavailable));
    }
}
