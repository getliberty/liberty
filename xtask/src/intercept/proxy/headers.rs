//! Hop-by-hop header handling (RFC 9110 §7.6.1): headers that describe one
//! connection, not the message, and so must not cross the proxy.

use hyper::header::{
    CONNECTION, HeaderMap, HeaderName, HeaderValue, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, TE,
    TRAILER, TRANSFER_ENCODING, UPGRADE,
};

/// Hop-by-hop headers that are always connection-specific.
const HOP_BY_HOP: [HeaderName; 9] = [
    CONNECTION,
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-connection"),
    PROXY_AUTHENTICATE,
    PROXY_AUTHORIZATION,
    TE,
    TRAILER,
    TRANSFER_ENCODING,
    UPGRADE,
];

/// The protocol a message asks to upgrade to: its `Upgrade` value, when its
/// `Connection` header lists `upgrade`.
pub(super) fn requested_upgrade(headers: &HeaderMap) -> Option<HeaderValue> {
    connection_options(headers)
        .any(|option| option.eq_ignore_ascii_case("upgrade"))
        .then(|| headers.get(UPGRADE).cloned())
        .flatten()
}

/// Removes every hop-by-hop header, including those the `Connection` header
/// names. With `upgrade`, the message continues an upgrade handshake, so
/// `Connection: upgrade` and `Upgrade: <upgrade>` are restored.
pub(super) fn strip_hop_by_hop(headers: &mut HeaderMap, upgrade: Option<HeaderValue>) {
    // An option that is not a valid header name cannot name a header in the
    // map, so there is nothing to remove for it.
    let named: Vec<HeaderName> = connection_options(headers)
        .filter_map(|option| HeaderName::from_bytes(option.as_bytes()).ok())
        .collect();
    for name in named.iter().chain(&HOP_BY_HOP) {
        headers.remove(name);
    }
    if let Some(protocol) = upgrade {
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, protocol);
    }
}

/// The comma-separated options of every `Connection` header, trimmed.
fn connection_options(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(CONNECTION)
        .iter()
        // Options are tokens (visible ASCII); a value with other bytes names
        // no header name `strip_hop_by_hop` could remove.
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|option| !option.is_empty())
}

#[cfg(test)]
mod tests {
    use hyper::header::{CONNECTION, CONTENT_TYPE, HeaderMap, HeaderValue, UPGRADE};

    use super::{requested_upgrade, strip_hop_by_hop};

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|&(name, value)| (name.parse().unwrap(), HeaderValue::from_static(value)))
            .collect()
    }

    #[test]
    fn strips_fixed_and_connection_named_headers() {
        let mut map = headers(&[
            ("connection", "keep-alive, X-Session"),
            ("keep-alive", "timeout=5"),
            ("x-session", "abc"),
            ("transfer-encoding", "chunked"),
            ("te", "trailers"),
            ("content-type", "text/plain"),
        ]);

        strip_hop_by_hop(&mut map, None);

        assert_eq!(map.len(), 1);
        assert_eq!(map[CONTENT_TYPE], "text/plain");
    }

    #[test]
    fn keeps_the_upgrade_handshake() {
        let mut map = headers(&[("connection", "Upgrade"), ("upgrade", "websocket")]);

        let upgrade = requested_upgrade(&map);
        strip_hop_by_hop(&mut map, upgrade);

        assert_eq!(map[CONNECTION], "upgrade");
        assert_eq!(map[UPGRADE], "websocket");
    }

    #[test]
    fn upgrade_without_connection_option_is_not_requested() {
        let map = headers(&[("upgrade", "websocket")]);

        assert_eq!(requested_upgrade(&map), None);
    }

    #[test]
    fn ignores_malformed_connection_options() {
        let mut map = headers(&[("connection", "bad header name, ,close")]);

        strip_hop_by_hop(&mut map, None);

        assert!(map.is_empty());
    }
}
