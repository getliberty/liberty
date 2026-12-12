//! [`PeerMemory`]: the result memory one client address may hold at once,
//! so a few slow readers on one address cannot fill the whole pool
//! (SEC-1, `api/slow-readers-stall-queries`). The cap is a quarter of the
//! pool plus one share ([`PeerLimit`]): a query reserves a whole share
//! before it runs and keeps only its JSON's length, so an address may
//! leave up to a quarter of the pool unsent and still run its next query.
//! A cap of a bare share would stall a client's every query behind one
//! small unsent result (an HTTP/2 stream it has not read yet).
//!
//! The address and the table of addresses: [`PeerTable`].

use std::sync::Arc;

use tokio::sync::Semaphore;

use super::table::{Peer, PeerPermit, PeerTable, PooledPermit};
use crate::admission::RequestBudget;
use crate::error::ApiError;

/// The result memory one address may hold, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerLimit(usize);

impl PeerLimit {
    /// A quarter of a pool of `pool` bytes, plus one `share`.
    pub(crate) fn of(pool: usize, share: u32) -> Self {
        // Lossless: a `u32` fits a `usize` on every supported target.
        Self((pool / 4).saturating_add(share as usize))
    }
}

/// The result memory of each client address.
#[derive(Debug, Clone)]
pub(crate) struct PeerMemory(PeerTable);

/// Cancellation can drop the last waiter after its holder has released
/// the semaphore, without ever returning from the acquire. Recheck the
/// table on every exit, after the acquire future has dropped its reference.
struct PeerWait<'a> {
    table: &'a PeerTable,
    peer: Peer,
}

impl Drop for PeerWait<'_> {
    fn drop(&mut self) {
        self.table.forget_if_unused(self.peer);
    }
}

impl PeerMemory {
    pub(crate) fn new(limit: PeerLimit) -> Self {
        Self(PeerTable::new(limit.0))
    }

    /// `bytes` of `peer`'s memory, waited for until the request deadline.
    pub(crate) async fn reserve(
        &self,
        budget: &RequestBudget,
        peer: Peer,
        bytes: u32,
    ) -> Result<PeerPermit, ApiError> {
        let _wait = PeerWait {
            table: &self.0,
            peer,
        };
        let acquired = budget
            .acquire(self.0.semaphore(peer), bytes, "result memory of one client")
            .await?;
        Ok(self.0.hold(peer, acquired))
    }

    /// `bytes` of `peer`'s memory and then of `pool` now, never queued
    /// ([`PeerTable::try_charge`]).
    pub(crate) fn try_charge(
        &self,
        pool: &Arc<Semaphore>,
        peer: Option<Peer>,
        bytes: u32,
    ) -> Option<PooledPermit> {
        self.0.try_charge(pool, peer, bytes)
    }

    /// Addresses that hold memory or wait for it now.
    #[cfg(test)]
    pub(crate) fn addresses(&self) -> usize {
        self.0.addresses()
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;
    use crate::admission::body_memory::{BodyMemory, BodyPool};
    use crate::admission::result_memory::ResultMemory;

    /// A request from `peer` over `memory` that waits at most 50 ms.
    fn budget(memory: &ResultMemory, peer: [u8; 4]) -> RequestBudget {
        RequestBudget {
            started: Instant::now(),
            deadline: Instant::now() + Duration::from_millis(50),
            timeout: Duration::from_millis(50),
            query_slots: crate::admission::AdmissionGate::new(
                crate::admission::GateKind::QuerySlot,
                8,
            ),
            store_slots: crate::admission::store_slot::StoreSlots::new(2, usize::MAX),
            result_memory: memory.clone(),
            body_memory: BodyMemory::for_request(&BodyPool::unbounded(), None),
            peer: Some(Peer::of(IpAddr::from(peer))),
            waiting_gate: crate::admission::WaitingGate::default(),
        }
    }

    #[test]
    fn a_peer_may_hold_a_quarter_of_the_pool_and_one_share() {
        assert_eq!(PeerLimit::of(800, 100), PeerLimit(300));
        assert_eq!(PeerLimit::of(100, 100), PeerLimit(125));
    }

    /// Eight shares of 100 bytes: one address reserves three (a quarter
    /// and one) and waits for a fourth until its deadline, while another
    /// address still gets its share; the address is forgotten once it
    /// holds nothing.
    #[tokio::test]
    async fn one_address_holds_at_most_its_part_of_the_pool() {
        let memory = ResultMemory::new(NonZeroUsize::new(8).unwrap(), 100);
        let one = budget(&memory, [10, 0, 0, 1]);
        let first = memory.reserve(&one).await.unwrap();
        let second = memory.reserve(&one).await.unwrap();
        let third = memory.reserve(&one).await.unwrap();
        assert!(matches!(
            memory.reserve(&one).await,
            Err(ApiError::Timeout { .. })
        ));
        let other = memory.reserve(&budget(&memory, [10, 0, 0, 2])).await;
        assert!(other.is_ok());
        assert_eq!(memory.available(), 400);
        let held = first.hold("x".repeat(10)).unwrap();
        drop((second, third, other));
        assert_eq!(
            memory.available(),
            790,
            "the held result keeps its 10 bytes"
        );
        assert_eq!(memory.peers(), 1);
        drop(held);
        assert_eq!((memory.available(), memory.peers()), (800, 0));
    }

    #[tokio::test]
    async fn cancellation_after_wakeup_forgets_the_last_waiter() {
        let memory = ResultMemory::new(NonZeroUsize::MIN, 100);
        let one = budget(&memory, [10, 0, 0, 1]);
        let pressure = memory.reserve(&one).await.unwrap();
        let mut queued = Box::pin(memory.reserve(&one));
        assert!(futures_util::poll!(&mut queued).is_pending());
        drop(pressure);
        // The last holder woke this waiter, but it never polls again.
        drop(queued);
        assert_eq!((memory.available(), memory.peers()), (100, 0));
    }
}
