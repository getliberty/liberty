//! A byte budget shared by the stages of one import: a stage takes room for
//! what it is about to hold and gives it back when it drops it, so a fast
//! producer waits instead of piling up entries (review I3, Q12).
//!
//! Waiting is the only outcome: a request larger than the whole budget is
//! granted the whole budget, so an oversized entry runs alone instead of
//! failing. `O(1)` per request (a `tokio` semaphore).

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{Error, Result};

/// Room for at most `max` bytes in flight.
#[derive(Debug, Clone)]
pub(crate) struct ByteBudget {
    room: Arc<Semaphore>,
    max: u32,
}

/// Room taken from a [`ByteBudget`]; given back on drop.
pub(crate) type Room = OwnedSemaphorePermit;

impl ByteBudget {
    /// A budget of `bytes`, at most `u32::MAX` (the semaphore's unit).
    pub(crate) fn new(bytes: u64) -> Self {
        let max = clamp(bytes).max(1);
        Self {
            room: Arc::new(Semaphore::new(max as usize)),
            max,
        }
    }

    /// Waits for room for `bytes` (the whole budget when larger).
    /// [`Error::BudgetClosed`] only if the semaphore was closed, which
    /// nothing does (it is private to this type).
    pub(crate) async fn take(&self, bytes: u64) -> Result<Room> {
        let wanted = clamp(bytes).min(self.max);
        Arc::clone(&self.room)
            .acquire_many_owned(wanted)
            .await
            .map_err(Error::BudgetClosed)
    }
}

/// `bytes` in the semaphore's unit, saturating.
fn clamp(bytes: u64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded by u32::MAX on the line above"
    )]
    let clamped = bytes.min(u64::from(u32::MAX)) as u32;
    clamped
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::ByteBudget;

    #[tokio::test]
    async fn room_waits_until_given_back_and_a_large_request_runs_alone() {
        let budget = ByteBudget::new(100);
        let first = budget.take(60).await.unwrap();
        let waiting = tokio::time::timeout(Duration::from_millis(20), budget.take(60)).await;
        assert!(waiting.is_err(), "60 + 60 bytes waits");
        drop(first);
        let second = budget.take(60).await.unwrap();
        drop(second);
        let huge = tokio::time::timeout(Duration::from_millis(20), budget.take(1 << 20)).await;
        assert!(huge.is_ok(), "a request over the budget takes all of it");
    }
}
