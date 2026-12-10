//! [`ByteGate`]: a process-wide byte budget on one FIFO semaphore, the one
//! memory gate of this crate (the compute pool's decode memory and the
//! upload memory).
//!
//! A `u32` semaphore weight reaches almost 4 TiB in KiB units. Requests
//! round up. Decode capacity rounds down. Uploads can also use a final
//! partial KiB, but only by holding every permit. This keeps the exact byte
//! ceiling even when many small requests share the gate.
//! Every operation is O(1) apart from the semaphore's FIFO wait. Waiters are
//! served in order: a smaller request never overtakes a queued larger one,
//! and a waiter that goes away gives back what was already assigned to it.

use std::sync::Arc;

use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore, TryAcquireError};

/// Bytes per unit of the semaphore.
const UNIT: u64 = 1 << 10;

/// Why a gate refused bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// More than the whole capacity: it could never be granted.
    OverCapacity,
    /// Not free now ([`ByteGate::try_acquire`], [`BytePermit::try_grow`]).
    Full,
    /// [`ByteGate::close`] closed the gate.
    Closed,
}

impl From<AcquireError> for Refused {
    /// An `AcquireError` carries nothing but "closed".
    fn from(_: AcquireError) -> Self {
        Self::Closed
    }
}

/// A byte budget. Bytes are held by [`BytePermit`]s and given back when
/// they drop. A clone is a handle to the same budget.
#[derive(Debug, Clone)]
pub(crate) struct ByteGate {
    units: Arc<Semaphore>,
    /// Effective capacity in bytes, including any exclusive remainder.
    capacity: u64,
}

impl ByteGate {
    /// A gate of `bytes`, rounded down to whole KiB.
    pub(crate) fn new(bytes: u64) -> Self {
        Self::with_exclusive_remainder(bytes / UNIT * UNIT)
    }

    /// Keep a partial KiB available for a single upload at the limit.
    /// No extra permit is available to concurrent smaller uploads.
    pub(crate) fn with_exclusive_remainder(bytes: u64) -> Self {
        let capacity = bytes.min(u64::from(u32::MAX) * UNIT);
        Self {
            units: Arc::new(Semaphore::new(permits(capacity) as usize)),
            capacity,
        }
    }

    /// The effective byte limit, as reported on refusal.
    pub(crate) fn capacity_bytes(&self) -> u64 {
        self.capacity
    }

    /// Waits until `bytes` are free and holds them.
    ///
    /// # Errors
    ///
    /// [`Refused::OverCapacity`] at once, [`Refused::Closed`] when the gate
    /// is closed before or while waiting.
    pub(crate) async fn acquire(&self, bytes: u64) -> Result<BytePermit, Refused> {
        let weight = self.weight(bytes)?;
        let permit = Arc::clone(&self.units)
            .acquire_many_owned(weight)
            .await
            .map_err(Refused::from)?;
        Ok(self.permit(permit))
    }

    /// Holds `bytes` if they are free now; never waits.
    ///
    /// # Errors
    ///
    /// [`Refused::OverCapacity`], [`Refused::Full`] or [`Refused::Closed`].
    pub(crate) fn try_acquire(&self, bytes: u64) -> Result<BytePermit, Refused> {
        let weight = self.weight(bytes)?;
        self.try_units(weight).map(|permit| self.permit(permit))
    }

    /// Whether `bytes` are within the capacity (free or not).
    pub(crate) fn fits(&self, bytes: u64) -> bool {
        self.weight(bytes).is_ok()
    }

    /// Refuses every waiting and later request (graceful shutdown); bytes
    /// already held stay held until their permits drop.
    pub(crate) fn close(&self) {
        self.units.close();
    }

    fn permit(&self, units: OwnedSemaphorePermit) -> BytePermit {
        BytePermit {
            units,
            gate: self.clone(),
        }
    }

    /// Permits for the shared charge or [`Refused::OverCapacity`].
    fn weight(&self, bytes: u64) -> Result<u32, Refused> {
        if bytes > self.capacity {
            return Err(Refused::OverCapacity);
        }
        Ok(permits(counted_bytes(bytes, self.capacity)))
    }

    fn try_units(&self, units: u32) -> Result<OwnedSemaphorePermit, Refused> {
        Arc::clone(&self.units)
            .try_acquire_many_owned(units)
            .map_err(|error| match error {
                TryAcquireError::NoPermits => Refused::Full,
                TryAcquireError::Closed => Refused::Closed,
            })
    }
}

/// The charge for an admitted request, shared with the import scheduler.
/// Only the full capacity can carry a fractional unit.
pub(crate) const fn counted_bytes(bytes: u64, capacity: u64) -> u64 {
    let rounded = bytes.div_ceil(UNIT).saturating_mul(UNIT);
    if rounded < capacity {
        rounded
    } else {
        capacity
    }
}

/// Whole units in a charge or capacity. A fractional charge is the whole
/// gate, including one exclusive permit when the entire gate is below a KiB.
fn permits(charge: u64) -> u32 {
    if charge == 0 {
        0
    } else {
        clamped(charge / UNIT).max(1)
    }
}

/// `units` as a semaphore weight, clamped to `u32::MAX` (4 TiB).
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to `u32::MAX` first, so the cast is exact"
)]
const fn clamped(units: u64) -> u32 {
    if units > u32::MAX as u64 {
        u32::MAX
    } else {
        units as u32
    }
}

/// Bytes held from a [`ByteGate`]; dropping it gives them back. It keeps
/// its gate, so it can only ever grow from the budget it came from.
#[derive(Debug)]
pub(crate) struct BytePermit {
    units: OwnedSemaphorePermit,
    gate: ByteGate,
}

impl BytePermit {
    /// Grows the permit to hold `bytes` in all, if the difference is free
    /// now; never waits, and never shrinks.
    ///
    /// # Errors
    ///
    /// Those of [`ByteGate::try_acquire`]; the permit is unchanged.
    pub(crate) fn try_grow(&mut self, bytes: u64) -> Result<(), Refused> {
        let held = clamped(self.units.num_permits() as u64);
        let more = self.gate.weight(bytes)?.saturating_sub(held);
        if more > 0 {
            self.units.merge(self.gate.try_units(more)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Polls `future` once, without a runtime: deterministic, no timing.
    fn poll_once<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn capacity_rounds_down_and_requests_round_up() {
        let gate = ByteGate::new(3 * UNIT + 1);
        assert_eq!(gate.capacity_bytes(), 3 * UNIT);
        let held = gate.try_acquire(2 * UNIT + 1).unwrap();
        assert_eq!(gate.try_acquire(1).unwrap_err(), Refused::Full);
        drop(held);
        assert!(gate.try_acquire(3 * UNIT).is_ok());
    }

    #[test]
    fn fractional_capacity_can_only_be_used_exclusively() {
        let cap = 3 * UNIT + 1;
        let gate = ByteGate::with_exclusive_remainder(cap);
        let mut growing = gate.try_acquire(UNIT).unwrap();
        let other = gate.try_acquire(2 * UNIT).unwrap();
        assert_eq!(gate.try_acquire(1).unwrap_err(), Refused::Full);
        assert_eq!(growing.try_grow(cap), Err(Refused::Full));
        drop(other);
        growing.try_grow(cap).unwrap();
        assert_eq!(gate.try_acquire(1).unwrap_err(), Refused::Full);
        assert_eq!(growing.try_grow(cap + 1), Err(Refused::OverCapacity));
        drop(growing);
        assert!(gate.try_acquire(cap).is_ok());
    }

    #[test]
    fn more_than_the_capacity_is_refused_even_when_free() {
        let gate = ByteGate::new(4 * UNIT);
        assert_eq!(
            gate.try_acquire(4 * UNIT + 1).unwrap_err(),
            Refused::OverCapacity
        );
        assert_eq!(
            gate.try_acquire(u64::MAX).unwrap_err(),
            Refused::OverCapacity
        );
    }

    #[test]
    fn a_capacity_past_four_tib_is_clamped() {
        let gate = ByteGate::new(u64::MAX);
        assert_eq!(gate.capacity_bytes(), u64::from(u32::MAX) * UNIT);
        assert!(gate.try_acquire(u64::from(u32::MAX) * UNIT).is_ok());
    }

    #[test]
    fn growing_takes_only_the_difference_and_leaves_a_refused_permit_unchanged() {
        let gate = ByteGate::new(4 * UNIT);
        let mut permit = gate.try_acquire(UNIT).unwrap();
        permit.try_grow(3 * UNIT).unwrap();
        assert_eq!(gate.units.available_permits(), 1);
        assert_eq!(permit.try_grow(5 * UNIT), Err(Refused::OverCapacity));
        let other = gate.try_acquire(UNIT).unwrap();
        assert_eq!(permit.try_grow(4 * UNIT), Err(Refused::Full));
        assert_eq!(permit.units.num_permits(), 3);
        drop((permit, other));
        assert_eq!(gate.units.available_permits(), 4);
    }

    #[test]
    fn acquire_waits_until_the_bytes_are_free() {
        let gate = ByteGate::new(2 * UNIT);
        let held = gate.try_acquire(2 * UNIT).unwrap();
        let mut wait = pin!(gate.acquire(UNIT));
        assert!(poll_once(wait.as_mut()).is_pending());
        drop(held);
        let Poll::Ready(Ok(permit)) = poll_once(wait.as_mut()) else {
            panic!("released bytes wake the waiter");
        };
        assert_eq!(permit.units.num_permits(), 1);
    }

    #[test]
    fn a_dropped_waiter_returns_its_partial_assignment() {
        let gate = ByteGate::new(4 * UNIT);
        let (first, second) = (
            gate.try_acquire(2 * UNIT).unwrap(),
            gate.try_acquire(2 * UNIT).unwrap(),
        );
        {
            let mut wait = pin!(gate.acquire(4 * UNIT));
            assert!(poll_once(wait.as_mut()).is_pending());
            // Assigned to the queued waiter, not yet granted.
            drop(first);
            assert_eq!(gate.units.available_permits(), 0);
            assert!(poll_once(wait.as_mut()).is_pending());
        }
        drop(second);
        assert_eq!(gate.units.available_permits(), 4);
    }

    #[test]
    fn try_acquire_does_not_overtake_a_waiter() {
        let gate = ByteGate::new(4 * UNIT);
        let (first, second) = (
            gate.try_acquire(2 * UNIT).unwrap(),
            gate.try_acquire(2 * UNIT).unwrap(),
        );
        let mut wait = pin!(gate.acquire(3 * UNIT));
        assert!(poll_once(wait.as_mut()).is_pending());
        drop(first);
        assert_eq!(gate.try_acquire(UNIT).unwrap_err(), Refused::Full);
        drop(second);
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(Ok(_))));
        assert!(gate.try_acquire(UNIT).is_ok());
    }

    #[test]
    fn closing_refuses_a_queued_waiter_and_later_requests() {
        let gate = ByteGate::new(UNIT);
        let held = gate.try_acquire(UNIT).unwrap();
        let mut wait = pin!(gate.acquire(UNIT));
        assert!(
            poll_once(wait.as_mut()).is_pending(),
            "queued before the close"
        );
        gate.close();
        assert!(matches!(
            poll_once(wait.as_mut()),
            Poll::Ready(Err(Refused::Closed))
        ));
        assert_eq!(gate.try_acquire(0).unwrap_err(), Refused::Closed);
        drop(held);
    }
}
