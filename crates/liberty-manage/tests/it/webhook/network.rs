//! The SSRF guard over resolved addresses.

use std::net::IpAddr;

use ipnet::IpNet;
use liberty_manage::webhook::{AddressClass, NON_PUBLIC, NetworkError, NetworkPolicy, Reach};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn net(text: &str) -> IpNet {
    text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn policy(allowed: &[&str]) -> NetworkPolicy {
    NetworkPolicy::new(allowed.iter().map(|text| net(text))).unwrap_or_else(|e| panic!("{e}"))
}

/// One address inside every row of the table (the row's first address),
/// refused with the row's class. A row shadowed by an earlier one would fail.
#[test]
fn every_non_public_row_is_refused() {
    let policy = NetworkPolicy::default();
    for (range, class) in NON_PUBLIC {
        let first = range.network();
        assert_eq!(policy.decide(first), Reach::Refused(*class), "{range}");
    }
}

#[test]
fn network_policy_refuses_private_loopback_and_link_local() {
    use AddressClass::{LinkLocal, Loopback, NotUnicast, Private, Reserved, Unspecified};
    let policy = NetworkPolicy::default();
    let cases = [
        ("127.0.0.1", Loopback),
        ("::1", Loopback),
        ("10.1.2.3", Private),
        ("172.31.255.255", Private),
        ("100.127.0.1", Private),
        ("fd00:ec2::254", Private),
        ("169.254.169.254", LinkLocal),
        ("fe80::1", LinkLocal),
        ("0.1.2.3", Unspecified),
        ("::", Unspecified),
        ("239.1.1.1", NotUnicast),
        ("255.255.255.255", NotUnicast),
        ("198.19.0.1", Reserved),
        ("192.0.0.170", Reserved),
        ("250.1.1.1", Reserved),
        ("2001::1", Reserved),
        ("2001:db8::1", Reserved),
        ("3fff::1", Reserved),
        ("100::1", Reserved),
        ("64:ff9b:1::1", Private),
        ("4000::1", Reserved),
        ("::ffff:127.0.0.1", Loopback),
        ("::7f00:1", Loopback),
        ("64:ff9b::a9fe:a9fe", LinkLocal),
        ("2002:a00:1::", Private),
        ("2002:7f00:1::1", Loopback),
    ];
    for (text, class) in cases {
        assert_eq!(policy.decide(ip(text)), Reach::Refused(class), "{text}");
    }
    for public in [
        "93.184.216.34",
        "2606:2800:220:1::1",
        "64:ff9b::5db8:d822",
        "2002:5db8:d822::1",
    ] {
        assert_eq!(policy.decide(ip(public)), Reach::Public, "{public}");
    }
}

#[test]
fn allowed_network_opens_only_its_range() {
    let lan = policy(&["10.0.0.0/8"]);
    assert_eq!(lan.decide(ip("10.9.9.9")), Reach::Allowed);
    assert_eq!(
        lan.decide(ip("192.168.0.1")),
        Reach::Refused(AddressClass::Private)
    );
    assert_eq!(
        lan.decide(ip("127.0.0.1")),
        Reach::Refused(AddressClass::Loopback)
    );
}

#[test]
fn allowlist_matches_the_resolved_and_the_embedded_address() {
    // The IPv4 range covers its mapped and 6to4 forms; an IPv6 range
    // covers the address as resolved.
    let v4 = policy(&["10.0.0.0/8"]);
    assert_eq!(v4.decide(ip("::ffff:10.9.9.9")), Reach::Allowed);
    assert_eq!(v4.decide(ip("2002:a09:909::1")), Reach::Allowed);
    let mapped = policy(&["::ffff:10.0.0.0/104"]);
    assert_eq!(mapped.decide(ip("::ffff:10.9.9.9")), Reach::Allowed);
    assert_eq!(
        mapped.decide(ip("10.9.9.9")),
        Reach::Refused(AddressClass::Private)
    );
}

#[test]
fn catch_all_networks_are_refused() {
    for text in ["0.0.0.0/0", "::/0"] {
        let error = NetworkPolicy::new([net("10.0.0.0/8"), net(text)]);
        assert_eq!(error, Err(NetworkError::CatchAll(net(text))), "{text}");
    }
}

/// A network holding a whole IPv4-embedding prefix reaches every IPv4
/// address through it (loopback and metadata included): a catch-all too.
#[test]
fn networks_embedding_every_ipv4_address_are_refused() {
    let catch_all = [
        "::ffff:0:0/96",
        "::/96",
        "64:ff9b::/96",
        "2002::/16",
        "::/64",
        "::ffff:0:0/95",
        "64:ff9b::/32",
        "2000::/3",
    ];
    for text in catch_all {
        let error = NetworkPolicy::new([net(text)]);
        assert_eq!(error, Err(NetworkError::CatchAll(net(text))), "{text}");
    }
    for narrower in ["::ffff:10.0.0.0/104", "64:ff9b::a00:0/104", "2002:a00::/24"] {
        assert!(NetworkPolicy::new([net(narrower)]).is_ok(), "{narrower}");
    }
}
