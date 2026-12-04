//! Paying for the work inside one operation (SEC-15): an operation whose
//! cost is not known before it runs (`match`, which is `O(term × token)` at
//! worst) counts its units of work and pays them to a [`Meter`] in chunks
//! as it goes, so a meter that refuses (a step limit, a deadline) stops it
//! mid-way. The evaluator's meter charges its step budget; pure callers
//! use [`Free`].

use std::convert::Infallible;

/// Units of work an operation counts before it pays them: about 65 µs of
/// comparisons, so a refusing meter stops it within that.
const CHUNK: u64 = 1 << 16;

/// Takes payment for work done.
pub(crate) trait Meter {
    /// Why the meter stopped the work.
    type Stop;

    /// `units` more units of work; `Err` stops the operation.
    fn pay(&mut self, units: u64) -> Result<(), Self::Stop>;
}

/// The work of one operation not paid yet.
#[derive(Debug)]
pub(crate) struct Work<M> {
    pending: u64,
    meter: M,
}

impl<M: Meter> Work<M> {
    pub(crate) fn new(meter: M) -> Self {
        Self { pending: 0, meter }
    }

    /// Counts `units`; pays when a chunk has accumulated. `O(1)`.
    #[inline]
    pub(crate) fn add(&mut self, units: u64) -> Result<(), M::Stop> {
        self.pending = self.pending.saturating_add(units);
        if self.pending >= CHUNK {
            self.settle()
        } else {
            Ok(())
        }
    }

    /// Pays everything counted so far.
    pub(crate) fn settle(&mut self) -> Result<(), M::Stop> {
        match std::mem::take(&mut self.pending) {
            0 => Ok(()),
            units => self.meter.pay(units),
        }
    }

    /// Whether `spent` units counted locally should be added now: callers
    /// count a tight loop in a local and add it at this size.
    #[inline]
    pub(crate) fn due(spent: u64) -> bool {
        spent >= CHUNK
    }
}

/// A meter that takes any work: unbounded, for pure callers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Free;

impl Meter for Free {
    type Stop = Infallible;

    fn pay(&mut self, _units: u64) -> Result<(), Infallible> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{CHUNK, Meter, Work};

    /// Refuses once more than `room` units were paid.
    struct Room {
        room: u64,
        paid: u64,
    }

    impl Meter for &mut Room {
        type Stop = u64;

        fn pay(&mut self, units: u64) -> Result<(), u64> {
            self.paid += units;
            if self.paid > self.room {
                Err(self.paid)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn work_is_paid_in_chunks_and_on_settling() {
        let mut room = Room {
            room: CHUNK,
            paid: 0,
        };
        let mut work = Work::new(&mut room);
        assert_eq!(work.add(CHUNK - 1), Ok(()));
        assert_eq!(work.add(1), Ok(()));
        assert_eq!(work.add(5), Ok(()));
        assert_eq!(work.settle(), Err(CHUNK + 5));
        assert_eq!(work.settle(), Ok(()), "nothing left to pay");
    }
}
