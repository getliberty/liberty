//! The connection caps with synthetic peers: trusted proxies, addresses,
//! networks and the light peers' reserve.

use super::*;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// Two proxy connections and one more for direct peers, each of which
/// may hold one.
fn caps() -> ConnectionCaps {
    let limits = HttpLimits {
        max_connections: 3,
        max_connections_per_peer: 1,
        direct_connection_reserve: 1,
        ..HttpLimits::DEFAULT
    };
    let trusted = TrustedProxies::new(["10.0.0.0/8".parse().unwrap()]);
    ConnectionCaps::new(&limits, Arc::new(trusted))
}

/// Caps without proxies: `max_connections` 64 (a light reserve of 4),
/// `per_peer` per address and `per_network` per network.
fn direct(per_peer: usize, per_network: usize) -> ConnectionCaps {
    let limits = HttpLimits {
        max_connections: 64,
        max_connections_per_peer: per_peer,
        max_connections_per_network: per_network,
        ..HttpLimits::DEFAULT
    };
    assert_eq!(limits.light_peer_reserve(), 4);
    ConnectionCaps::new(&limits, Arc::default())
}

#[test]
fn with_the_proxy_cap_full_a_direct_peer_still_connects() {
    let caps = caps();
    let held: Vec<_> = ["10.0.0.1", "10.0.0.2"]
        .map(|proxy| caps.admit(ip(proxy)).unwrap())
        .into();
    assert!(
        held.iter()
            .all(|slot| matches!(slot, ConnectionSlot::Proxy(_)))
    );
    assert_eq!(caps.admit(ip("10.0.0.3")).err(), Some(Refused::ProxiesFull));
    let direct = caps.admit(ip("192.0.2.1")).unwrap();
    assert!(matches!(direct, ConnectionSlot::Direct { .. }));
    drop(held);
    assert!(caps.admit(ip("10.0.0.3")).is_ok());
}

#[test]
fn untrusted_peers_stay_capped_per_address() {
    let caps = caps();
    let _held = caps.admit(ip("192.0.2.1")).unwrap();
    assert_eq!(
        caps.admit(ip("192.0.2.1")).err(),
        Some(Refused::PeerFull(Peer::of(ip("192.0.2.1"))))
    );
    assert!(caps.admit(ip("192.0.2.2")).is_ok());
}

#[test]
fn networks_are_ipv6_48s_and_ipv4_24s() {
    let network = |text| Network::of(Peer::of(ip(text)));
    assert_eq!(network("2001:db8:1:2::1"), network("2001:db8:1:ffff::9"));
    assert_ne!(network("2001:db8:1::1"), network("2001:db8:2::1"));
    assert_eq!(network("192.0.2.1"), network("192.0.2.254"));
    assert_ne!(network("192.0.2.1"), network("192.0.3.1"));
    assert_eq!(network("::ffff:192.0.2.7"), network("192.0.2.1"));
}

/// Audit row `api/ipv6-prefix-exhaustion` (review M4): every /64 of a /48
/// is a fresh address, but the /48 shares one cap, and so does an IPv4
/// /24; a neighbouring network is not affected.
#[test]
fn one_network_cannot_take_more_than_its_cap() {
    let caps = direct(2, 6);
    let held: Vec<_> = (0..3_u16)
        .flat_map(|subnet| {
            let address = format!("2001:db8:7:{subnet:x}::1");
            [caps.admit(ip(&address)), caps.admit(ip(&address))]
        })
        .map(Result::unwrap)
        .collect();
    let next = ip("2001:db8:7:ff::1");
    assert_eq!(
        caps.admit(next).err(),
        Some(Refused::NetworkFull(Network::of(Peer::of(next))))
    );
    assert!(caps.admit(ip("2001:db8:8::1")).is_ok());
    let ipv4: Vec<_> = (1..=6)
        .map(|last| caps.admit(ip(&format!("198.51.100.{last}"))))
        .collect();
    assert!(ipv4.iter().all(Result::is_ok));
    assert!(matches!(
        caps.admit(ip("198.51.100.200")),
        Err(Refused::NetworkFull(_))
    ));
    drop(held);
    assert!(caps.admit(next).is_ok());
}

/// Networks whose addresses each hold many connections fill the shared
/// connections (60 of 64); the reserve (4) still takes light peers (a
/// browser, a probe), never another connection of a heavy one.
#[test]
fn the_reserve_keeps_accepting_light_peers() {
    let per_peer = 2 * HttpLimits::LIGHT_PEER_CONNECTIONS;
    let caps = direct(per_peer, per_peer);
    let mut heavy = Vec::new();
    for network in 0..4_u8 {
        let address = ip(&format!("203.0.{network}.1"));
        for _ in 0..per_peer {
            match caps.admit(address) {
                Ok(slot) => heavy.push(slot),
                Err(refused) => {
                    assert_eq!(refused, Refused::ReservedForLightPeers(Peer::of(address)));
                }
            }
        }
    }
    assert_eq!(heavy.len(), 60);
    assert!(heavy.iter().all(|slot| matches!(
        slot,
        ConnectionSlot::Direct {
            shared: Some(_),
            ..
        }
    )));
    let light: Vec<_> = (1..=4)
        .map(|last| caps.admit(ip(&format!("192.0.2.{last}"))).unwrap())
        .collect();
    assert!(
        light
            .iter()
            .all(|slot| matches!(slot, ConnectionSlot::Direct { shared: None, .. }))
    );
    drop(heavy);
    assert!(matches!(
        caps.admit(ip("203.0.3.1")),
        Ok(ConnectionSlot::Direct {
            shared: Some(_),
            ..
        })
    ));
}
