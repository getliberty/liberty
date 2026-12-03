//! The client address key used for both HTTP admission and management rate limits.

use std::net::{IpAddr, Ipv6Addr};

/// The client address of a request: a request extension the server's
/// accept loop sets on every request of a connection. IPv6 addresses are
/// kept as their /64 and IPv4-mapped ones as IPv4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientAddress(IpAddr);

impl ClientAddress {
    /// The peer `address` counts as.
    pub fn of(address: IpAddr) -> Self {
        Self(match address {
            IpAddr::V4(v4) => IpAddr::V4(v4),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
            },
        })
    }

    /// The canonical IP address of this peer (IPv6 truncated to its /64).
    pub const fn ip(self) -> IpAddr {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn an_ipv6_host_counts_as_its_64() {
        let host = |text: &str| ClientAddress::of(text.parse().unwrap());
        assert_eq!(host("2001:db8:1:2::1"), host("2001:db8:1:2:ffff::9"));
        assert_ne!(host("2001:db8:1:2::1"), host("2001:db8:1:3::1"));
        assert_eq!(
            host("::ffff:10.0.0.1"),
            ClientAddress::of(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)))
        );
    }
}
