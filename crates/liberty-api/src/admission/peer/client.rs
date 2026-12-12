//! [`TrustedProxies`] and [`ClientAddress`]: which address a request comes
//! from. The one home of that rule (audit row `api/trusted-proxy-peer`).
//!
//! A connection from an address the operator did not list is its own
//! client: any forwarding header it sends is ignored, since a client writes
//! it freely and would pick its own per-address caps. A connection from a
//! listed reverse proxy carries requests of many clients, so each request's
//! client is read from `X-Forwarded-For` (the header nginx, `HAProxy`, Caddy,
//! Traefik and the cloud load balancers append to; RFC 7239 `Forwarded` is
//! not read): walking it from the right, the first address that is not a
//! listed proxy is the client. The left part was written by whoever
//! connected first, the client itself, and is never believed. An entry that
//! does not parse stops the walk and the request counts as the proxy's own
//! (the shared cap it had before this setting existed): never a panic,
//! never a guess.
//!
//! The walk is linear in the entries it reads and stops at the first
//! untrusted one, so it reads one entry per trusted hop plus one; it
//! allocates nothing. The header's size is bounded by the connection's
//! header limits.

use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use http::HeaderMap;
use http::header::HeaderName;
use ipnet::{IpNet, Ipv4Net};

use super::table::Peer;

/// The forwarding header a trusted proxy appends the address it accepted
/// to.
const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// One reverse proxy address or network whose connections carry
/// `X-Forwarded-For`: a CIDR (`10.0.0.0/8`, `fd00:1::/48`) or one address
/// (`10.0.0.5`, `::1`). An IPv4-mapped network (`::ffff:10.0.0.0/104`) is
/// the IPv4 network it maps, since peers are compared in canonical form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedProxy(IpNet);

/// The widest IPv4 network a proxy entry may name.
const MIN_IPV4_PREFIX: u8 = 8;
/// The widest IPv6 network a proxy entry may name.
const MIN_IPV6_PREFIX: u8 = 32;

/// Why a trusted-proxy entry was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrustedProxyError {
    /// Neither a CIDR nor an address.
    #[error(
        "`{0}` is not an address or CIDR network; give one like `10.0.0.5`, `10.0.0.0/8` or `fd00:1::/48`"
    )]
    Unparsable(String),
    /// A network whose address has host bits set (`10.0.0.5/8`): a typo
    /// for one address or for the network, never silently the network.
    #[error(
        "`{entry}` has host bits set; give the one proxy `{address}` or the whole network \
         `{network}`"
    )]
    HostBitsSet {
        /// The entry as given.
        entry: String,
        /// The address it names.
        address: String,
        /// The network it lies in.
        network: String,
    },
    /// A network wider than /8 (IPv4) or /32 (IPv6), `/0` included: any
    /// client in it could forge X-Forwarded-For and choose its own
    /// per-address caps.
    #[error(
        "`{0}` is wider than /8 (IPv4) or /32 (IPv6), so clients in it could forge \
         X-Forwarded-For; list only the reverse proxies' addresses or networks"
    )]
    TooBroad(String),
}

impl FromStr for TrustedProxy {
    type Err = TrustedProxyError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let net = match text.parse::<IpNet>() {
            Ok(net) => canonical(net),
            // Not a network: one address, or nothing (the typed error
            // names the entry and both forms).
            Err(_not_a_network) => match text.parse::<IpAddr>() {
                Ok(address) => IpNet::from(address.to_canonical()),
                Err(_not_an_address) => return Err(TrustedProxyError::Unparsable(text.to_owned())),
            },
        };
        if net != net.trunc() {
            return Err(TrustedProxyError::HostBitsSet {
                entry: text.to_owned(),
                address: net.addr().to_string(),
                network: net.trunc().to_string(),
            });
        }
        let widest = match net {
            IpNet::V4(_) => MIN_IPV4_PREFIX,
            IpNet::V6(_) => MIN_IPV6_PREFIX,
        };
        if net.prefix_len() < widest {
            return Err(TrustedProxyError::TooBroad(text.to_owned()));
        }
        Ok(Self(net))
    }
}

/// `net` as peers are compared: an IPv4-mapped network (`::ffff:0:0/96`
/// or narrower) as the IPv4 network it maps.
fn canonical(net: IpNet) -> IpNet {
    match net {
        IpNet::V6(v6) if v6.prefix_len() >= 96 => match v6.addr().to_ipv4_mapped() {
            // `prefix_len - 96` is at most 32: always a valid IPv4 prefix.
            Some(v4) => Ipv4Net::new(v4, v6.prefix_len() - 96).map_or(net, IpNet::V4),
            None => net,
        },
        _ => net,
    }
}

impl std::fmt::Display for TrustedProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The reverse proxies whose `X-Forwarded-For` is believed. Empty (the
/// default): nobody's, and every connection's TCP peer is its client.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Box<[IpNet]>);

impl TrustedProxies {
    /// The proxies `proxies` lists.
    pub fn new(proxies: impl IntoIterator<Item = TrustedProxy>) -> Self {
        Self(proxies.into_iter().map(|proxy| proxy.0).collect())
    }

    /// Whether connections from `address` are a trusted proxy's.
    pub(crate) fn trusts(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();
        self.0.iter().any(|net| net.contains(&address))
    }

    /// Who sent a request with `headers` over a connection from `peer`.
    pub(crate) fn client(&self, peer: IpAddr, headers: &HeaderMap) -> ClientAddress {
        if !self.trusts(peer) {
            return ClientAddress::Direct(peer);
        }
        let mut leftmost = None;
        for value in headers.get_all(X_FORWARDED_FOR).iter().rev() {
            let Ok(value) = value.to_str() else {
                return ClientAddress::Malformed(peer);
            };
            for entry in value.rsplit(',') {
                let Some(hop) = hop(entry) else {
                    return ClientAddress::Malformed(peer);
                };
                if !self.trusts(hop) {
                    return ClientAddress::Forwarded(hop);
                }
                leftmost = Some(hop);
            }
        }
        // Every hop is a listed proxy: the first one is where the request
        // entered the proxies' network.
        leftmost.map_or(ClientAddress::Direct(peer), ClientAddress::Forwarded)
    }
}

/// The address in one `X-Forwarded-For` entry: an address, optionally
/// with a port (`192.0.2.1:4711`, `[2001:db8::1]:4711`) or bracketed
/// (`[2001:db8::1]`), as proxies write it.
fn hop(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim_matches([' ', '\t']);
    let address = entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|socket| socket.ip()))
        .or_else(|| entry.strip_prefix('[')?.strip_suffix(']')?.parse().ok())?;
    Some(address.to_canonical())
}

/// Where a request's client address came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientAddress {
    /// The TCP peer: not a trusted proxy, or a trusted proxy that
    /// forwarded nothing (its own health checks).
    Direct(IpAddr),
    /// The rightmost `X-Forwarded-For` hop that is not a trusted proxy.
    Forwarded(IpAddr),
    /// A trusted proxy's `X-Forwarded-For` has an entry that is no
    /// address: the request counts as the proxy's (the TCP peer here).
    Malformed(IpAddr),
}

impl ClientAddress {
    /// The peer the per-address caps count this request as.
    pub(crate) fn peer(self) -> Peer {
        match self {
            Self::Direct(address) | Self::Forwarded(address) | Self::Malformed(address) => {
                Peer::of(address)
            }
        }
    }
}

#[cfg(test)]
mod tests;
