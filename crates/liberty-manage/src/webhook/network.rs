//! The SSRF guard: whether a webhook may connect to an address. Pure: the
//! delivery worker (decision `2026-12-17-webhook-delivery`) resolves the
//! host, asks [`NetworkPolicy`] about every address and connects only to
//! one it allowed, so a DNS answer that changes between check and connect
//! cannot redirect it.
//!
//! Only globally reachable unicast addresses are public. The table is the
//! IANA IPv4 and IPv6 Special-Purpose Address Registries' rows marked
//! "Globally Reachable: False" (as of 2026-12), plus multicast; Rust's
//! unstable `IpAddr::is_global` encodes the same registries. IPv6 outside
//! global unicast `2000::/3` is never public. Addresses that embed an IPv4
//! address (IPv4-mapped `::ffff:0:0/96`, IPv4-compatible `::/96`, NAT64
//! `64:ff9b::/96`, 6to4 `2002::/16`) are judged as that IPv4 address.
//!
//! An instance administrator opens a non-public range with `liberty
//! hook allow-network add <cidr>` (`hook.allow_network`, CLI only; table
//! `webhook_network_allowlist`); it matches the address as resolved or as
//! the IPv4 address it embeds. A catch-all is refused: `/0`, or an IPv6
//! network holding a whole IPv4-embedding prefix (it would reach every
//! IPv4 address, loopback and metadata included). The same shape as svix-server's webhook
//! client: blocked ranges over resolved addresses plus an operator subnet
//! allowlist.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::{IpNet, Ipv4Net, Ipv6Net};

/// Why an address is not public.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressClass {
    /// `127.0.0.0/8`, `::1`.
    Loopback,
    /// RFC 1918, shared (carrier-grade NAT), IPv6 unique local and
    /// site-local, local-use NAT64.
    Private,
    /// `169.254.0.0/16` (cloud metadata services), `fe80::/10`.
    LinkLocal,
    /// `0.0.0.0/8`, `::`.
    Unspecified,
    /// Multicast or broadcast.
    NotUnicast,
    /// Documentation, benchmarking, protocol assignments, discard,
    /// Teredo, future use, and IPv6 outside `2000::/3`.
    Reserved,
}

/// The policy's decision on one address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// A public address.
    Public,
    /// A non-public address inside an allowed network.
    Allowed,
    /// Refused.
    Refused(AddressClass),
}

/// A network the policy cannot allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NetworkError {
    /// A `/0` network, or one holding a whole IPv4-embedding prefix
    /// ([`EMBEDS_IPV4`]), would open every address or every IPv4 address
    /// (loopback and cloud metadata included).
    #[error(
        "allowing {0} would let webhooks reach every address (or every IPv4 address through \
         IPv6); name a narrower network"
    )]
    CatchAll(IpNet),
}

/// The IPv6 prefixes whose addresses [`NetworkPolicy::decide`] judges as
/// the IPv4 address they embed: allowing one whole allows all of IPv4.
const EMBEDS_IPV4: [Ipv6Net; 4] = [
    Ipv6Net::new_assert(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96),
    Ipv6Net::new_assert(Ipv6Addr::UNSPECIFIED, 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
];

const fn v4(a: u8, b: u8, c: u8, d: u8, prefix: u8, class: AddressClass) -> (IpNet, AddressClass) {
    (
        IpNet::V4(Ipv4Net::new_assert(Ipv4Addr::new(a, b, c, d), prefix)),
        class,
    )
}

const fn v6(head: [u16; 3], prefix: u8, class: AddressClass) -> (IpNet, AddressClass) {
    let ip = Ipv6Addr::new(head[0], head[1], head[2], 0, 0, 0, 0, 0);
    (IpNet::V6(Ipv6Net::new_assert(ip, prefix)), class)
}

/// The non-public ranges, more specific rows first (the first match
/// names the class).
pub const NON_PUBLIC: &[(IpNet, AddressClass)] = {
    use AddressClass::{LinkLocal, Loopback, NotUnicast, Private, Reserved, Unspecified};
    &[
        v4(0, 0, 0, 0, 8, Unspecified),
        v4(10, 0, 0, 0, 8, Private),
        v4(100, 64, 0, 0, 10, Private),
        v4(127, 0, 0, 0, 8, Loopback),
        v4(169, 254, 0, 0, 16, LinkLocal),
        v4(172, 16, 0, 0, 12, Private),
        v4(192, 0, 0, 0, 24, Reserved),
        v4(192, 0, 2, 0, 24, Reserved),
        v4(192, 168, 0, 0, 16, Private),
        v4(198, 18, 0, 0, 15, Reserved),
        v4(198, 51, 100, 0, 24, Reserved),
        v4(203, 0, 113, 0, 24, Reserved),
        v4(224, 0, 0, 0, 4, NotUnicast),
        v4(255, 255, 255, 255, 32, NotUnicast),
        v4(240, 0, 0, 0, 4, Reserved),
        (IpNet::V6(UNSPECIFIED_V6), Unspecified),
        (IpNet::V6(LOOPBACK_V6), Loopback),
        v6([0x64, 0xff9b, 1], 48, Private),
        v6([0x100, 0, 0], 64, Reserved),
        v6([0x2001, 0xdb8, 0], 32, Reserved),
        v6([0x2001, 0, 0], 23, Reserved),
        v6([0x3fff, 0, 0], 20, Reserved),
        v6([0xfc00, 0, 0], 7, Private),
        v6([0xfe80, 0, 0], 10, LinkLocal),
        v6([0xfec0, 0, 0], 10, Private),
        v6([0xff00, 0, 0], 8, NotUnicast),
    ]
};

const UNSPECIFIED_V6: Ipv6Net = Ipv6Net::new_assert(Ipv6Addr::UNSPECIFIED, 128);
const LOOPBACK_V6: Ipv6Net = Ipv6Net::new_assert(Ipv6Addr::LOCALHOST, 128);

/// IPv6 global unicast: anything outside it is [`AddressClass::Reserved`].
const GLOBAL_UNICAST: Ipv6Net = Ipv6Net::new_assert(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

/// Which addresses webhooks may connect to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkPolicy {
    allowed: Vec<IpNet>,
}

impl NetworkPolicy {
    /// Public addresses and the `allowed` networks; refuses a catch-all
    /// ([`NetworkError::CatchAll`]).
    pub fn new(allowed: impl IntoIterator<Item = IpNet>) -> Result<Self, NetworkError> {
        let allowed: Vec<IpNet> = allowed.into_iter().collect();
        match allowed.iter().find(|net| catches_all(net)) {
            Some(net) => Err(NetworkError::CatchAll(*net)),
            None => Ok(Self { allowed }),
        }
    }

    /// Public addresses and loopback (`127.0.0.0/8`, `::1/128`), keeping
    /// RFC 1918 private, link-local/metadata, and reserved ranges blocked.
    pub fn public_and_loopback() -> Self {
        Self {
            allowed: vec![
                IpNet::V4(Ipv4Net::new_assert(Ipv4Addr::new(127, 0, 0, 0), 8)),
                IpNet::V6(LOOPBACK_V6),
            ],
        }
    }

    /// Whether a webhook may connect to `ip`.
    /// `O(non-public rows + allowed networks)`.
    pub fn decide(&self, ip: IpAddr) -> Reach {
        let reached = embedded_v4(ip).map_or(ip, IpAddr::V4);
        let Some(class) = class_of(reached) else {
            return Reach::Public;
        };
        let allows = |net: &IpNet| net.contains(&ip) || net.contains(&reached);
        if self.allowed.iter().any(allows) {
            Reach::Allowed
        } else {
            Reach::Refused(class)
        }
    }
}

/// Whether allowing `net` allows every address, or every IPv4 address
/// through a prefix that embeds it. O(1).
fn catches_all(net: &IpNet) -> bool {
    match net {
        _ if net.prefix_len() == 0 => true,
        IpNet::V4(_) => false,
        IpNet::V6(v6) => EMBEDS_IPV4.iter().any(|prefix| v6.contains(prefix)),
    }
}

fn class_of(ip: IpAddr) -> Option<AddressClass> {
    let listed = NON_PUBLIC.iter().find(|(net, _)| net.contains(&ip));
    match (listed, ip) {
        (Some((_, class)), _) => Some(*class),
        (None, IpAddr::V6(v6)) if !GLOBAL_UNICAST.contains(&v6) => Some(AddressClass::Reserved),
        (None, _) => None,
    }
}

/// The IPv4 address an IPv6 address carries to: IPv4-mapped and
/// IPv4-compatible (`::` and `::1` excepted), NAT64 `64:ff9b::/96`, and
/// 6to4 `2002:AABB:CCDD::/48`.
fn embedded_v4(ip: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(v6) = ip else {
        return None;
    };
    let [s0, s1, s2, s3, s4, s5, s6, s7] = v6.segments();
    let from = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    if v6.is_unspecified() || v6.is_loopback() {
        None
    } else if let Some(v4) = v6.to_ipv4() {
        Some(v4)
    } else if [s0, s1, s2, s3, s4, s5] == [0x64, 0xff9b, 0, 0, 0, 0] {
        Some(from(s6, s7))
    } else if s0 == 0x2002 {
        Some(from(s1, s2))
    } else {
        None
    }
}
