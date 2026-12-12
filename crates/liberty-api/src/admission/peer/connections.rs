//! [`ConnectionCaps`]: which connections the accept loop keeps, by who
//! opened them (security review of `api/trusted-proxy-peer`; audit row
//! `api/ipv6-prefix-exhaustion`).
//!
//! A direct peer holds at most `max_connections_per_peer` connections (an
//! IPv6 address by its /64), and its [`Network`] (an IPv6 /48, an IPv4
//! /24) at most `max_connections_per_network`, so neither one host nor
//! the many cheap addresses of one network can fill `max_connections`.
//! Direct peers share `max_connections` less a reserve
//! (`HttpLimits::light_peer_reserve`); once that is full, only a light
//! peer (one holding fewer than `HttpLimits::LIGHT_PEER_CONNECTIONS`) is
//! kept, from the reserve, so addresses that each hold many connections
//! cannot stop the accept loop for a browser or a probe. The caps nest as
//! the address prefixes do (as hierarchical per-prefix limits on routers'
//! connection tables); the reserve follows the "reserve for small users"
//! of fair admission (Envoy's overload manager keeps one for its own
//! health checks).
//!
//! A trusted reverse proxy carries many clients over its connections, so it
//! takes no per-address permit; instead the trusted proxies together hold
//! at most `max_connections - direct_connection_reserve`, so one client
//! behind a proxy cannot fill `max_connections` and lock out health probes
//! and operators that connect directly. Past any cap a new connection is
//! closed at once. Three locks and one atomic (direct) or one atomic
//! (proxy) per accept.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use liberty_core::HttpLimits;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::client::TrustedProxies;
use super::table::{Peer, PeerPermit, PeerTable};

/// The network a client address counts in for the connection caps: an
/// IPv6 address's /48 (a site's usual allocation, 65,536 /64s), an IPv4
/// address's /24.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Network(IpAddr);

impl Network {
    /// The network of `peer`.
    pub(crate) fn of(peer: Peer) -> Self {
        Self(match peer.ip() {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from_bits(v4.to_bits() & (u32::MAX << 8))),
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 80))),
        })
    }
}

/// The caps the accept loop applies before serving a connection.
#[derive(Debug, Clone)]
pub(crate) struct ConnectionCaps {
    per_peer: PeerTable,
    per_network: PeerTable<Network>,
    /// The connections direct peers share: `max_connections` less the
    /// light peers' reserve.
    shared: Arc<Semaphore>,
    proxies: Arc<Semaphore>,
    trusted: Arc<TrustedProxies>,
}

/// What a kept connection holds until it closes (dropping it gives the
/// permits back; nothing reads them).
#[derive(Debug)]
#[expect(dead_code, reason = "the permits are held for their drop only")]
pub(crate) enum ConnectionSlot {
    /// One of its address's `max_connections_per_peer`, one of its
    /// network's `max_connections_per_network`, and one of the shared
    /// connections (`None`: it came from the light peers' reserve).
    Direct {
        peer: PeerPermit,
        network: PeerPermit<Network>,
        shared: Option<OwnedSemaphorePermit>,
    },
    /// One of the trusted proxies' shared connections.
    Proxy(OwnedSemaphorePermit),
}

/// Why a connection was closed at accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its address holds its whole `max_connections_per_peer`.
    PeerFull(Peer),
    /// Its network holds its whole `max_connections_per_network`.
    NetworkFull(Network),
    /// The shared connections are full and its address is not light: only
    /// the light peers' reserve is left.
    ReservedForLightPeers(Peer),
    /// The trusted proxies hold every connection they may.
    ProxiesFull,
}

impl ConnectionCaps {
    /// The caps of `limits` for connections from `trusted` proxies and
    /// everyone else.
    pub(crate) fn new(limits: &HttpLimits, trusted: Arc<TrustedProxies>) -> Self {
        let proxies = limits
            .max_connections
            .saturating_sub(limits.direct_connection_reserve);
        let shared = limits
            .max_connections
            .saturating_sub(limits.light_peer_reserve());
        Self {
            per_peer: PeerTable::new(limits.max_connections_per_peer),
            per_network: PeerTable::new(limits.max_connections_per_network),
            shared: semaphore(shared),
            proxies: semaphore(proxies),
            trusted,
        }
    }

    /// The slot a new connection from `address` takes, or why it is closed.
    pub(crate) fn admit(&self, address: IpAddr) -> Result<ConnectionSlot, Refused> {
        if self.trusted.trusts(address) {
            return try_permit(&self.proxies)
                .map(ConnectionSlot::Proxy)
                .ok_or(Refused::ProxiesFull);
        }
        let peer = Peer::of(address);
        let network = Network::of(peer);
        let peer_permit = self
            .per_peer
            .try_take(peer)
            .ok_or(Refused::PeerFull(peer))?;
        let network_permit = self
            .per_network
            .try_take(network)
            .ok_or(Refused::NetworkFull(network))?;
        let shared = match try_permit(&self.shared) {
            Some(shared) => Some(shared),
            // Light: fewer than `LIGHT_PEER_CONNECTIONS` before this one.
            None if self.per_peer.held(peer) <= HttpLimits::LIGHT_PEER_CONNECTIONS => None,
            None => return Err(Refused::ReservedForLightPeers(peer)),
        };
        Ok(ConnectionSlot::Direct {
            peer: peer_permit,
            network: network_permit,
            shared,
        })
    }
}

fn semaphore(permits: usize) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(permits.min(Semaphore::MAX_PERMITS)))
}

/// One permit of `semaphore` now, or `None` when all are held. Its only
/// other refusal, `Closed`, cannot happen: this owns the semaphore and
/// never closes it.
fn try_permit(semaphore: &Arc<Semaphore>) -> Option<OwnedSemaphorePermit> {
    Arc::clone(semaphore).try_acquire_owned().ok()
}

#[cfg(test)]
mod tests;
