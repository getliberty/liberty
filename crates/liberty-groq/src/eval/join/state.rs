//! What one evaluation's joins hold: the cells, the `Indexed` slots
//! (`slot`), the index allowance, and the frame counter.

use std::sync::Arc;

use foldhash::fast::RandomState;

use super::cells::Cells;
use super::index::{Refused, Reservation};
use super::probe::Scratch;
use super::record::Stop;
use super::slot::Slot;
use crate::eval::Evaluator;
use crate::eval::charge::Share;
use crate::eval::scope::Frame;
use crate::source::DocumentSource;
use crate::value::Value;

/// The join state of one evaluation.
#[derive(Debug)]
pub(crate) struct Join {
    pub(super) cells: Cells,
    pub(super) scans: Scans,
    /// The bytes the domains and the indexes may still hold.
    pub(super) index_allowance: Share,
    /// The bytes they may hold in all: `index_allowance` before anything
    /// was reserved.
    index_limit: u64,
    /// The last filter evaluation's frame.
    frame: Frame,
}

impl Join {
    /// Nothing built; the domains and indexes may hold `index_allowance`
    /// bytes.
    pub(crate) fn new(index_allowance: u64) -> Self {
        Self {
            cells: Cells::default(),
            scans: Scans::default(),
            index_allowance: Share::new(index_allowance),
            index_limit: index_allowance,
            frame: Frame::NONE,
        }
    }

    /// Whether `bytes` of the index allowance are free now, short of what
    /// is left, or more than the allowance holds in all. `O(1)`.
    pub(super) fn room(&self, bytes: u64) -> Room {
        if self.index_allowance.left() >= bytes {
            Room::Free
        } else if bytes <= self.index_limit {
            Room::Taken
        } else {
            Room::Never
        }
    }

    /// A frame no filter evaluation of this evaluation has used.
    pub(crate) fn next_frame(&mut self) -> Frame {
        self.frame = self.frame.next();
        self.frame
    }
}

/// Whether a build of some size fits the index allowance ([`Join::room`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Room {
    /// It fits now.
    Free,
    /// It fits the allowance, but not what is left of it now. Part of
    /// what is held comes back: a key set is given back when its filter
    /// evaluation ends. Domains and indexes are held to the end of the
    /// evaluation, so the room may also never come back; a later
    /// evaluation tries again either way.
    Taken,
    /// It is larger than the whole allowance: it can never fit.
    Never,
}

/// The `Indexed` slots of one evaluation.
#[derive(Debug, Default)]
pub(crate) struct Scans {
    slots: Vec<Slot>,
    /// Seeded at random per evaluation (`index`).
    pub(super) hasher: RandomState,
    pub(super) scratch: Scratch,
}

impl Scans {
    /// What `slot` holds, taken out while it is evaluated (an evaluation
    /// never reaches its own slot again).
    pub(super) fn take(&mut self, slot: usize) -> Slot {
        self.slots
            .get_mut(slot)
            .map_or_else(Slot::default, std::mem::take)
    }

    /// Puts back what [`Self::take`] took.
    pub(super) fn put(&mut self, slot: usize, state: Slot) {
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, Slot::default);
        }
        self.slots[slot] = state;
    }
}

/// The documents for which no domain conjunct is `false`, in source order.
#[derive(Debug, Default)]
pub(super) struct Domain {
    pub(super) documents: Vec<Value>,
    /// The position of each in the source.
    pub(super) sources: Vec<u32>,
    /// The documents of the source.
    pub(super) scanned: u32,
}

/// A domain being recorded by a first evaluation, its memory reserved
/// from the index allowance before each document is added.
pub(super) struct DomainRecording {
    /// Why it stopped recording, once it did.
    refused: Option<Refused>,
    domain: Domain,
    reserved: Reservation,
    scanned: usize,
}

impl DomainRecording {
    /// Nothing recorded yet.
    pub(super) fn new() -> Self {
        Self {
            refused: None,
            domain: Domain::default(),
            reserved: Reservation::default(),
            scanned: 0,
        }
    }

    /// The next document of the source, `Some` when it is in the domain.
    /// `O(1)` amortised.
    pub(super) fn next<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        source: usize,
        document: Option<Value>,
    ) {
        self.scanned = source + 1;
        let (None, Some(document)) = (self.refused, document) else {
            return;
        };
        // Past `u32` positions, or over the allowance, recording stops:
        // the filter scans the source.
        let Ok(position) = u32::try_from(source) else {
            self.refused = Some(Refused::Positions);
            return;
        };
        match self.reserved.take(ev, DOCUMENT_BYTES) {
            Ok(()) => {
                self.domain.documents.push(document);
                self.domain.sources.push(position);
            }
            Err(refused) => self.refused = Some(refused),
        }
    }

    /// The domain, if the scan was `complete` and it fit; else why not
    /// (`Stop::Sink` when the sink stopped the scan), and what it reserved
    /// is given back.
    pub(super) fn finish<S: DocumentSource + ?Sized>(
        mut self,
        ev: &mut Evaluator<'_, S>,
        complete: bool,
    ) -> Result<Arc<Domain>, Stop> {
        let stop = match (self.refused, u32::try_from(self.scanned)) {
            (Some(Refused::Memory { need }), _) => Stop::Memory { need },
            (Some(Refused::Positions), _) | (None, Err(_)) => Stop::Positions,
            (None, Ok(scanned)) if complete => {
                self.domain.scanned = scanned;
                return Ok(Arc::new(self.domain));
            }
            (None, Ok(_)) => Stop::Sink,
        };
        self.reserved.release(ev);
        Err(stop)
    }
}

/// Bytes a domain holds per document at most: its value (a reference to
/// the source's, never a copy) and its source position, counted twice
/// for the slack of a doubling `Vec`.
const DOCUMENT_BYTES: u64 = 2 * (size_of::<Value>() + size_of::<u32>()) as u64;

/// The documents a pass over a domain did not test, counted as it goes:
/// what the scan, which tests each, would have charged for them.
pub(super) struct Skips<'d> {
    domain: &'d Domain,
    /// The next domain position not counted yet.
    next: usize,
    /// The least the scan charges a document outside the domain, and one
    /// in it the term rejects.
    outside: u64,
    rejected: u64,
}

impl<'d> Skips<'d> {
    pub(super) fn new(domain: &'d Domain, (outside, rejected): (u64, u64)) -> Self {
        Self {
            domain,
            next: 0,
            outside,
            rejected,
        }
    }

    /// The pass tests the document at domain position `position` next:
    /// the steps of those skipped since the last. `O(1)`.
    pub(super) fn to(&mut self, position: usize) -> u64 {
        let source = self.domain.sources.get(position).copied();
        self.until(position, source.unwrap_or(self.domain.scanned))
    }

    /// The pass ran to the end of the source: the steps of those skipped
    /// after the last document it tested.
    pub(super) fn end(&mut self) -> u64 {
        self.until(self.domain.documents.len(), self.domain.scanned)
    }

    fn until(&mut self, position: usize, source: u32) -> u64 {
        let from = match self.next.checked_sub(1) {
            Some(last) => self.domain.sources[last] + 1,
            None => 0,
        };
        let rejected = position.saturating_sub(self.next) as u64;
        let outside = u64::from(source.saturating_sub(from)).saturating_sub(rejected);
        self.next = position + 1;
        outside * self.outside + rejected * self.rejected
    }
}

#[cfg(test)]
mod tests {
    use super::{Join, Room};

    #[test]
    fn room_is_free_up_to_what_is_left_and_never_past_the_whole_allowance() {
        let mut join = Join::new(100);
        assert!(join.index_allowance.reserve(40));
        assert_eq!(join.room(60), Room::Free, "exactly what is left");
        assert_eq!(join.room(61), Room::Taken);
        assert_eq!(join.room(100), Room::Taken, "exactly the whole allowance");
        assert_eq!(join.room(101), Room::Never);
    }
}
