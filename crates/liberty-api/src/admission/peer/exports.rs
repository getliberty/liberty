//! [`ExportSlots`]: the global export gate paired with a per-address cap in
//! [`PeerTable`], so one client address cannot hold every `/data/export`
//! snapshot slot and starve other peers (audit row `api/export-per-peer-cap`).
//!
//! A request takes its address's permit first (when it has a [`Peer`], set by
//! `serve` from [`ClientAddress`](super::ClientAddress) /
//! [`TrustedProxies`](super::TrustedProxies)), then one permit of the global
//! export gate. Refusal is immediate (never queues) and drops any taken
//! permit, returning [`ExportRefused::PeerFull`] or
//! [`ExportRefused::GlobalFull`] so the route maps each to a 503 attributed on
//! `liberty.gate`.

use tokio::sync::{OwnedSemaphorePermit, TryAcquireError};

use super::table::{Peer, PeerPermit, PeerTable};
use crate::admission::gate::{AdmissionGate, GateKind, GateSnapshot};

/// Global export gate plus per-peer export cap. Cheap to clone (`Arc`s).
#[derive(Debug, Clone)]
pub(crate) struct ExportSlots {
    gate: AdmissionGate,
    per_peer: PeerTable,
}

/// One held export slot (global permit + optional per-peer permit).
/// Dropping it frees both permits immediately.
#[derive(Debug)]
#[expect(dead_code, reason = "the permits are held for their drop only")]
pub(crate) struct ExportSlot {
    global: OwnedSemaphorePermit,
    peer: Option<PeerPermit>,
}

/// Why an export request could not take a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportRefused {
    /// Every global export slot is held (`max_concurrent_exports`).
    GlobalFull,
    /// This peer already holds its share (`max_exports_per_peer`).
    PeerFull(Peer),
    /// Global gate was closed (invariant violation).
    Closed,
}

impl ExportSlots {
    /// `global` export slots, of which one address may hold at most `per_peer`.
    pub(crate) fn new(global: usize, per_peer: usize) -> Self {
        Self {
            gate: AdmissionGate::new(GateKind::Export, global),
            per_peer: PeerTable::new(per_peer),
        }
    }

    /// Point-in-time occupancy and capacity of the global export gate.
    pub(crate) fn snapshot(&self) -> GateSnapshot {
        self.gate.snapshot()
    }

    /// Acquires one per-peer permit (when `peer` is `Some`) and one global
    /// export permit immediately, or refuses without holding either.
    pub(crate) fn try_acquire(&self, peer: Option<Peer>) -> Result<ExportSlot, ExportRefused> {
        if self.gate.capacity() == 0 {
            return Err(ExportRefused::GlobalFull);
        }
        let peer_permit = match peer {
            Some(peer) => Some(
                self.per_peer
                    .try_take(peer)
                    .ok_or(ExportRefused::PeerFull(peer))?,
            ),
            None => None,
        };
        match self.gate.try_acquire() {
            Ok(global) => Ok(ExportSlot {
                global,
                peer: peer_permit,
            }),
            // Dropping `peer_permit` returns the peer's permit at once.
            Err(TryAcquireError::NoPermits) => Err(ExportRefused::GlobalFull),
            Err(TryAcquireError::Closed) => Err(ExportRefused::Closed),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    fn v4(last: u8) -> Peer {
        Peer::of(IpAddr::V4(Ipv4Addr::new(198, 51, 100, last)))
    }

    #[test]
    fn one_peer_cannot_starve_another_and_drop_frees_its_slot() {
        let slots = ExportSlots::new(2, 1);
        let a = v4(1);
        let b = v4(2);

        let a_slot = slots.try_acquire(Some(a)).unwrap();
        assert_eq!(
            slots.try_acquire(Some(a)).unwrap_err(),
            ExportRefused::PeerFull(a)
        );
        assert_eq!(slots.snapshot().in_use, 1);

        let b_slot = slots.try_acquire(Some(b)).unwrap();
        assert_eq!(slots.snapshot().in_use, 2);
        // Third distinct peer sees GlobalFull and does not leak a peer table entry.
        assert_eq!(
            slots.try_acquire(Some(v4(3))).unwrap_err(),
            ExportRefused::GlobalFull
        );
        assert_eq!(slots.per_peer.addresses(), 2);

        drop(a_slot);
        assert_eq!(slots.snapshot().in_use, 1);
        assert_eq!(slots.per_peer.addresses(), 1);
        let a_again = slots.try_acquire(Some(a)).unwrap();
        assert_eq!(slots.snapshot().in_use, 2);

        drop((b_slot, a_again));
        assert_eq!(slots.snapshot().in_use, 0);
        assert_eq!(slots.per_peer.addresses(), 0);
    }

    #[test]
    fn ipv6_addresses_in_one_64_share_one_export_cap() {
        let slots = ExportSlots::new(4, 1);
        let first = Peer::of(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 1)));
        let same_64 = Peer::of(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 2)));
        let other_64 = Peer::of(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 3, 0, 0, 0, 1)));

        let _held = slots.try_acquire(Some(first)).unwrap();
        assert_eq!(
            slots.try_acquire(Some(same_64)).unwrap_err(),
            ExportRefused::PeerFull(first)
        );
        let _other = slots.try_acquire(Some(other_64)).unwrap();
    }

    #[test]
    fn disabled_exports_always_report_global_full() {
        let slots = ExportSlots::new(0, 0);
        assert_eq!(
            slots.try_acquire(Some(v4(1))).unwrap_err(),
            ExportRefused::GlobalFull
        );
        assert_eq!(
            slots.try_acquire(None).unwrap_err(),
            ExportRefused::GlobalFull
        );
    }
}
