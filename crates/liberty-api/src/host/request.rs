//! [`request_host`]: the host a request addresses, the one reading of it
//! (the host middleware, the dev login provider URL and the intercept
//! proxy of the test harness all use it).

use http::header::HOST;
use http::uri::Authority;
use http::{HeaderMap, Uri};
use liberty_wire::hosts::HostName;

use super::target::HostError;

/// The host a request addresses, as `host[:port]` like a `Host` header.
///
/// A request names its host in its `Host` header, in the authority of its
/// target (HTTP/1 absolute form, HTTP/2 `:authority`), or in both. The
/// authority wins when present (RFC 9112 §3.2.2, RFC 9113 §8.3.1), without
/// any userinfo; when both are present and name different hosts (port,
/// case and trailing dots aside: [`HostName`]) the request is refused with
/// [`HostError::Conflict`], so no layer can route by one and another layer
/// by the other. The port is kept: a URL built from the host (the dev
/// login's) must keep it.
pub fn request_host<'r>(headers: &'r HeaderMap, uri: &'r Uri) -> Result<&'r str, HostError> {
    let header = utf8_header(headers, HOST.as_str())?;
    match (uri.authority().map(without_userinfo), header) {
        (Some(authority), Some(header)) if !same_host(authority, header) => {
            Err(HostError::Conflict)
        }
        (Some(authority), _) => Ok(authority),
        (None, Some(header)) => Ok(header),
        (None, None) => Err(HostError::Missing),
    }
}

/// A header's value; `Err` when it is present but not UTF-8.
pub(crate) fn utf8_header<'h>(
    headers: &'h HeaderMap,
    name: &'static str,
) -> Result<Option<&'h str>, HostError> {
    headers
        .get(name)
        .map(|value| {
            std::str::from_utf8(value.as_bytes()).map_err(|error| HostError::NotUtf8 {
                header: name,
                error,
            })
        })
        .transpose()
}

/// `authority` without its `userinfo@`.
fn without_userinfo(authority: &Authority) -> &str {
    let text = authority.as_str();
    text.rsplit_once('@').map_or(text, |(_, host)| host)
}

/// Whether two host values name the same host (DNS names are
/// case-insensitive; ports and trailing dots do not route).
fn same_host(a: &str, b: &str) -> bool {
    HostName::parse(a)
        .as_str()
        .eq_ignore_ascii_case(HostName::parse(b).as_str())
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn headers(host: Option<&'static str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(host) = host {
            headers.insert(HOST, HeaderValue::from_static(host));
        }
        headers
    }

    fn host(header: Option<&'static str>, uri: &str) -> Result<String, HostError> {
        let uri: Uri = uri.parse().unwrap();
        request_host(&headers(header), &uri).map(str::to_owned)
    }

    #[test]
    fn the_host_header_alone_is_the_host() {
        assert_eq!(
            host(Some("p1.localhost:7350"), "/x"),
            Ok("p1.localhost:7350".into())
        );
    }

    /// Regression: over HTTP/2 the host comes from `:authority` and keeps
    /// its port, as a `Host` header does.
    #[test]
    fn the_authority_alone_is_the_host_with_its_port() {
        let expected = Ok("p1.localhost:7350".to_owned());
        assert_eq!(host(None, "https://p1.localhost:7350/x"), expected);
        assert_eq!(host(None, "https://user:pw@p1.localhost:7350/x"), expected);
    }

    #[test]
    fn the_authority_wins_over_a_host_header_naming_the_same_host() {
        assert_eq!(
            host(Some("P1.localhost."), "https://p1.localhost:7350/x"),
            Ok("p1.localhost:7350".into())
        );
    }

    #[test]
    fn a_host_header_naming_another_host_is_a_conflict() {
        assert_eq!(
            host(Some("p2.localhost:7350"), "https://p1.localhost:7350/x"),
            Err(HostError::Conflict)
        );
    }

    #[test]
    fn no_host_at_all_is_missing() {
        assert_eq!(host(None, "/x"), Err(HostError::Missing));
    }

    #[test]
    fn a_non_utf8_header_is_an_error_not_absent() {
        let mut map = HeaderMap::new();
        assert_eq!(utf8_header(&map, HOST.as_str()), Ok(None));
        map.insert(HOST, HeaderValue::from_bytes(b"p\xff").unwrap());
        let error = request_host(&map, &"/x".parse().unwrap()).unwrap_err();
        assert!(matches!(error, HostError::NotUtf8 { header: "host", .. }));
    }
}
