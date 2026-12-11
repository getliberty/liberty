//! [`ClientKey`]: where a call came from, as the rate limiter counts it.

use liberty_core::ClientAddress;
use std::net::IpAddr;

/// Where a call came from, as the rate limiter counts it: a network
/// client's address, or the local machine.
///
/// **Which address.** The HTTP adapter passes the request's client
/// address as `liberty-api` resolves it (`admission::peer::client`,
/// `TrustedProxies::client`: the TCP peer, or behind a trusted reverse
/// proxy its forwarded client); never a forwarding header read here.
///
/// **IPv6 per /64.** One IPv6 client usually holds a whole /64 and can
/// spray addresses in it, so an IPv6 address is keyed by its /64 prefix;
/// an IPv4-mapped IPv6 address is keyed as its IPv4 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientKey(Client);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Client {
    Address(ClientAddress),
    Local,
}

impl ClientKey {
    /// The local machine: the in-process `liberty` CLI, MCP over stdio.
    pub const LOCAL: Self = Self(Client::Local);

    /// A network client at `address` (see the type's docs for which
    /// address to pass).
    pub fn peer(address: IpAddr) -> Self {
        ClientAddress::of(address).into()
    }
}

impl From<ClientAddress> for ClientKey {
    fn from(address: ClientAddress) -> Self {
        Self(Client::Address(address))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_clients_are_keyed_per_64() {
        let peer = |text: &str| ClientKey::peer(text.parse().unwrap());
        assert_eq!(peer("2001:db8:1:2::1"), peer("2001:db8:1:2:ffff::9"));
        assert_ne!(peer("2001:db8:1:2::1"), peer("2001:db8:1:3::1"));
        assert_eq!(peer("::ffff:10.0.0.1"), peer("10.0.0.1"));
        assert_ne!(peer("10.0.0.1"), peer("10.0.0.2"));
        assert_ne!(peer("127.0.0.1"), ClientKey::LOCAL);
    }
}
