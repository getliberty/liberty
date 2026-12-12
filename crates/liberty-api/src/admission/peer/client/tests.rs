use std::net::IpAddr;

use http::{HeaderMap, HeaderValue};

use super::{ClientAddress, TrustedProxies, TrustedProxy, TrustedProxyError};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn proxies(list: &[&str]) -> TrustedProxies {
    TrustedProxies::new(list.iter().map(|entry| entry.parse().unwrap()))
}

fn forwarded(values: &[&[u8]]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for value in values {
        headers.append("x-forwarded-for", HeaderValue::from_bytes(value).unwrap());
    }
    headers
}

#[test]
fn a_header_from_an_untrusted_peer_is_ignored() {
    let headers = forwarded(&[b"198.51.100.7"]);
    let peer = ip("203.0.113.9");
    assert_eq!(
        TrustedProxies::default().client(peer, &headers),
        ClientAddress::Direct(peer),
        "nobody is trusted by default"
    );
    assert_eq!(
        proxies(&["10.0.0.0/8"]).client(peer, &headers),
        ClientAddress::Direct(peer)
    );
}

#[test]
fn a_trusted_chain_resolves_to_its_rightmost_untrusted_hop() {
    let trusted = proxies(&["10.0.0.0/8", "192.0.2.1"]);
    // The client forged its own entries on the left; the proxies appended
    // the client's real address, then each other's.
    let headers = forwarded(&[b"1.1.1.1, 10.9.9.9", b"198.51.100.7, 192.0.2.1"]);
    assert_eq!(
        trusted.client(ip("10.0.0.2"), &headers),
        ClientAddress::Forwarded(ip("198.51.100.7"))
    );
}

#[test]
fn a_trusted_proxy_without_the_header_is_its_own_client() {
    let peer = ip("10.0.0.2");
    assert_eq!(
        proxies(&["10.0.0.0/8"]).client(peer, &HeaderMap::new()),
        ClientAddress::Direct(peer)
    );
}

#[test]
fn a_chain_of_trusted_hops_resolves_to_where_it_entered() {
    let headers = forwarded(&[b"10.1.1.1, 10.2.2.2"]);
    assert_eq!(
        proxies(&["10.0.0.0/8"]).client(ip("10.0.0.2"), &headers),
        ClientAddress::Forwarded(ip("10.1.1.1"))
    );
}

#[test]
fn a_malformed_header_falls_back_to_the_peer() {
    let trusted = proxies(&["10.0.0.0/8"]);
    let peer = ip("10.0.0.2");
    let malformed: [&[u8]; 8] = [
        b"unknown",
        b"",
        b"198.51.100.7,,10.0.0.3",
        b"198.51.100.7, not-an-ip",
        b"999.1.1.1",
        b"[2001:db8::1",
        b"198.51.100.7; for=x",
        b"\xff\xfe",
    ];
    for value in malformed {
        assert_eq!(
            trusted.client(peer, &forwarded(&[value])),
            ClientAddress::Malformed(peer),
            "{}",
            String::from_utf8_lossy(value)
        );
    }
}

#[test]
fn an_untrusted_hop_left_of_a_malformed_one_is_not_reached() {
    // The walk stops at the first entry it cannot read, from the right.
    let headers = forwarded(&[b"198.51.100.7, garbage"]);
    let peer = ip("10.0.0.2");
    assert_eq!(
        proxies(&["10.0.0.0/8"]).client(peer, &headers),
        ClientAddress::Malformed(peer)
    );
}

#[test]
fn hops_with_ports_brackets_and_mapped_addresses_parse() {
    let trusted = proxies(&["10.0.0.0/8"]);
    let peer = ip("::ffff:10.0.0.2");
    for (value, client) in [
        (&b"198.51.100.7:4711"[..], "198.51.100.7"),
        (b"[2001:db8::1]:4711", "2001:db8::1"),
        (b"[2001:db8::1]", "2001:db8::1"),
        (b" 2001:db8::1\t", "2001:db8::1"),
        (b"::ffff:198.51.100.7", "198.51.100.7"),
        (b"198.51.100.7, ::ffff:10.0.0.9", "198.51.100.7"),
    ] {
        assert_eq!(
            trusted.client(peer, &forwarded(&[value])),
            ClientAddress::Forwarded(ip(client)),
            "{}",
            String::from_utf8_lossy(value)
        );
    }
}

#[test]
fn forwarded_clients_are_counted_as_their_own_peers() {
    let trusted = proxies(&["10.0.0.0/8"]);
    let proxy = ip("10.0.0.2");
    let one = trusted.client(proxy, &forwarded(&[b"198.51.100.7"]));
    let other = trusted.client(proxy, &forwarded(&[b"198.51.100.8"]));
    assert_ne!(one.peer(), other.peer());
    assert_ne!(one.peer(), ClientAddress::Direct(proxy).peer());
}

#[test]
fn entries_parse_as_networks_or_addresses() {
    let parse = |text: &str| text.parse::<TrustedProxy>().map(|proxy| proxy.to_string());
    assert_eq!(parse("10.0.0.0/8"), Ok("10.0.0.0/8".to_owned()));
    assert_eq!(parse(" 10.0.0.5 "), Ok("10.0.0.5/32".to_owned()));
    assert_eq!(parse("::1"), Ok("::1/128".to_owned()));
    assert_eq!(parse("fd00:1::/48"), Ok("fd00:1::/48".to_owned()));
    assert_eq!(
        parse("proxy.internal"),
        Err(TrustedProxyError::Unparsable("proxy.internal".to_owned()))
    );
}

/// `10.0.0.5/8` is a typo for one address or for the network: never
/// silently the whole /8.
#[test]
fn a_network_with_host_bits_set_is_refused_naming_both_readings() {
    let error = "10.0.0.5/8".parse::<TrustedProxy>().unwrap_err();
    assert_eq!(
        error,
        TrustedProxyError::HostBitsSet {
            entry: "10.0.0.5/8".to_owned(),
            address: "10.0.0.5".to_owned(),
            network: "10.0.0.0/8".to_owned(),
        }
    );
    let message = error.to_string();
    assert!(
        message.contains("`10.0.0.5`") && message.contains("`10.0.0.0/8`"),
        "{message}"
    );
}

/// Networks wider than /8 (IPv4) or /32 (IPv6), `/0` included, are refused.
#[test]
fn networks_wider_than_a_proxy_network_are_refused() {
    for entry in ["0.0.0.0/0", "10.0.0.0/7", "::/0", "fd00::/8", "2001::/31"] {
        assert_eq!(
            entry.parse::<TrustedProxy>(),
            Err(TrustedProxyError::TooBroad(entry.to_owned())),
            "{entry}"
        );
    }
    assert!("2001:db8::/32".parse::<TrustedProxy>().is_ok());
}

/// An IPv4-mapped network is the IPv4 network it maps: it matches the
/// (canonical) IPv4 peers it names.
#[test]
fn an_ipv4_mapped_network_matches_its_ipv4_peers() {
    let parse = |text: &str| text.parse::<TrustedProxy>().map(|proxy| proxy.to_string());
    assert_eq!(parse("::ffff:10.0.0.0/104"), Ok("10.0.0.0/8".to_owned()));
    assert_eq!(parse("::ffff:10.0.0.5"), Ok("10.0.0.5/32".to_owned()));
    let trusted = proxies(&["::ffff:10.0.0.0/104"]);
    assert!(trusted.trusts(ip("10.1.2.3")));
    assert!(trusted.trusts(ip("::ffff:10.1.2.3")));
    assert!(!trusted.trusts(ip("11.0.0.1")));
    // Wider than /8 once mapped.
    assert_eq!(
        "::ffff:0.0.0.0/96".parse::<TrustedProxy>(),
        Err(TrustedProxyError::TooBroad("::ffff:0.0.0.0/96".to_owned()))
    );
}
