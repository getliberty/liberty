//! [`PeerTable`]: one semaphore per client address, for the caps one
//! client may hold of a shared resource (its result memory, its
//! connections).
//!
//! The address is the request's client ([`Peer`], set by `serve` from
//! `client`: the TCP peer, or behind a trusted reverse proxy its
//! forwarded client), IPv6 by its /64 (one host's usual allocation, so a
//! host cannot take a fresh cap per address). A request that did not come
//! through the server's accept loop (in-process router tests) has no peer
//! and only the shared resource bounds it.
//!
//! A semaphore exists while some permit of its address is held or waited
//! for, and is forgotten when its last one is dropped: the table holds only
//! addresses that hold something, so it is bounded by what they hold. One
//! lock per permit taken and one per permit dropped.

pub(crate) use liberty_core::ClientAddress as Peer;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

type Peers<K> = Arc<Mutex<HashMap<K, Arc<Semaphore>>>>;

/// `per_peer` permits for each client address (or, with another key `K`,
/// for each network: `connections::Network`).
#[derive(Debug, Clone)]
pub(crate) struct PeerTable<K = Peer> {
    peers: Peers<K>,
    per_peer: usize,
}

/// Permits of a shared pool and of its client address's part of it, taken
/// together by [`PeerTable::try_charge`]; dropping it gives both back.
#[derive(Debug)]
pub(crate) struct PooledPermit<K: Copy + Eq + Hash = Peer> {
    pub(crate) pool: OwnedSemaphorePermit,
    pub(crate) peer: Option<PeerPermit<K>>,
}

/// Permits held by one address; dropping it gives them back.
#[derive(Debug)]
pub(crate) struct PeerPermit<K: Copy + Eq + Hash = Peer> {
    permit: Option<OwnedSemaphorePermit>,
    peer: K,
    peers: Peers<K>,
}

impl<K: Copy + Eq + Hash> PeerTable<K> {
    pub(crate) fn new(per_peer: usize) -> Self {
        Self {
            peers: Arc::default(),
            per_peer: per_peer.min(Semaphore::MAX_PERMITS),
        }
    }

    /// `peer`'s semaphore, created when it holds nothing yet. A caller that
    /// does not turn a permit of it into a [`PeerPermit`] calls
    /// [`Self::forget_if_unused`] after it.
    pub(crate) fn semaphore(&self, peer: K) -> Arc<Semaphore> {
        Arc::clone(
            lock(&self.peers)
                .entry(peer)
                .or_insert_with(|| Arc::new(Semaphore::new(self.per_peer))),
        )
    }

    /// `permit` of `peer`'s semaphore, given back (and the address
    /// forgotten when it then holds nothing) on drop.
    pub(crate) fn hold(&self, peer: K, permit: OwnedSemaphorePermit) -> PeerPermit<K> {
        PeerPermit {
            permit: Some(permit),
            peer,
            peers: Arc::clone(&self.peers),
        }
    }

    /// One of `peer`'s permits now, or `None` when it holds them all.
    pub(crate) fn try_take(&self, peer: K) -> Option<PeerPermit<K>> {
        self.try_take_many(peer, 1)
    }

    /// `permits` of `peer`'s permits now, or `None` when it holds too many
    /// to take them.
    fn try_take_many(&self, peer: K, permits: u32) -> Option<PeerPermit<K>> {
        let taken = self.semaphore(peer).try_acquire_many_owned(permits);
        match taken {
            Ok(permit) => Some(self.hold(peer, permit)),
            // Never closed: the table holds the semaphore and never closes
            // it. The address holds its whole cap.
            Err(TryAcquireError::NoPermits | TryAcquireError::Closed) => {
                self.forget_if_unused(peer);
                None
            }
        }
    }

    /// `permits` of `peer`'s part (when the request has an address), then
    /// of `pool`, now: `None` when either is short, giving back what this
    /// try took. Never queues, and never jumps a waiter queued on either
    /// semaphore: tokio hands released permits to its queue first, so a
    /// semaphore with a waiter has none available. Two atomic operations.
    pub(crate) fn try_charge(
        &self,
        pool: &Arc<Semaphore>,
        peer: Option<K>,
        permits: u32,
    ) -> Option<PooledPermit<K>> {
        let peer = match peer {
            Some(peer) => Some(self.try_take_many(peer, permits)?),
            None => None,
        };
        match Arc::clone(pool).try_acquire_many_owned(permits) {
            Ok(pool) => Some(PooledPermit { pool, peer }),
            // A shared pool is never closed; a closed one would admit
            // nothing. Dropping `peer` gives its part back.
            Err(TryAcquireError::NoPermits | TryAcquireError::Closed) => None,
        }
    }

    /// Forgets `peer`'s semaphore when nothing but the table holds it (no
    /// permit, no wait): under the lock every caller clones it from, so
    /// none can be on its way.
    pub(crate) fn forget_if_unused(&self, peer: K) {
        forget_if_unused(&self.peers, peer);
    }

    /// Permits `peer` holds now (0 when it holds none). One lock.
    pub(crate) fn held(&self, peer: K) -> usize {
        lock(&self.peers).get(&peer).map_or(0, |semaphore| {
            self.per_peer.saturating_sub(semaphore.available_permits())
        })
    }

    /// Addresses that hold permits or wait for them now.
    #[cfg(test)]
    pub(crate) fn addresses(&self) -> usize {
        lock(&self.peers).len()
    }
}

impl<K: Copy + Eq + Hash> PeerPermit<K> {
    /// Adds `other`'s permits to this one (both of the same address).
    pub(crate) fn merge(&mut self, mut other: Self) {
        if let (Some(permit), Some(more)) = (self.permit.as_mut(), other.permit.take()) {
            permit.merge(more);
        }
    }

    /// `permits` of this permit as a permit of their own; `None` when it
    /// holds fewer.
    pub(crate) fn split(&mut self, permits: usize) -> Option<Self> {
        let permit = self.permit.as_mut()?.split(permits)?;
        Some(Self {
            permit: Some(permit),
            peer: self.peer,
            peers: Arc::clone(&self.peers),
        })
    }
}

impl<K: Copy + Eq + Hash> Drop for PeerPermit<K> {
    fn drop(&mut self) {
        self.permit = None;
        forget_if_unused(&self.peers, self.peer);
    }
}

fn forget_if_unused<K: Copy + Eq + Hash>(peers: &Peers<K>, peer: K) {
    let mut peers = lock(peers);
    if peers
        .get(&peer)
        .is_some_and(|semaphore| Arc::strong_count(semaphore) == 1)
    {
        peers.remove(&peer);
    }
}

/// The map behind this lock has no invariant a panic could break, so a
/// poisoned lock is used as it is.
fn lock<K>(peers: &Peers<K>) -> MutexGuard<'_, HashMap<K, Arc<Semaphore>>> {
    peers.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    #[test]
    fn an_address_takes_at_most_its_cap_and_is_forgotten_when_it_holds_nothing() {
        let table = PeerTable::new(2);
        let one = Peer::of(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
        let other = Peer::of(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        let first = table.try_take(one).unwrap();
        let second = table.try_take(one).unwrap();
        assert!(table.try_take(one).is_none());
        let theirs = table.try_take(other);
        assert!(theirs.is_some());
        drop((first, theirs));
        assert_eq!(table.addresses(), 1);
        drop(second);
        assert_eq!(table.addresses(), 0);
    }
}
