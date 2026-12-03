//! [`Origin`]: one exact web origin as a browser sends it in the `Origin`
//! header (`scheme://host[:port]`, lowercase host, no default port). The
//! one parser of an exact origin: the operator's CORS allowlist
//! (`LIBERTY_CORS_ORIGINS`), the allowlist the CORS layer looks request
//! origins up in, and the origin of a login redirect target all use it.
//! A project's stored CORS *rule*, which may hold wildcards, is a different
//! thing: `liberty-manage` `CorsOrigin` (decision
//! `2026-12-04-cors-origin-model`).
//!
//! **Security (human review):** an [`Origin`] holds no user info, path,
//! query, fragment, whitespace, control character or CSP delimiter (`@`,
//! `\`, `;`, `,`, `'`, `"`), so it is safe to emit in a
//! `Content-Security-Policy` `form-action` source and can never equal a
//! header a browser did not send.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

/// Borrowed `(scheme, host, port)` of a `<scheme>://<host>[:<port>]` origin
/// text: visible ASCII, non-empty scheme and host, no path, query, fragment,
/// user info or backslash, and a valid `u16` port when present.
///
/// The one structural splitter shared by exact browser [`Origin`]s and
/// `liberty-manage`'s per-request CORS matcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginParts<'a> {
    /// Scheme (e.g. `"http"`, `"https"`, `"chrome-extension"`).
    pub scheme: &'a str,
    /// Host (IPv6 literals keep their brackets, e.g. `"[::1]"`).
    pub host: &'a str,
    /// Explicit port, if present.
    pub port: Option<u16>,
}

impl<'a> OriginParts<'a> {
    /// Splits `text` into scheme, host and optional port without allocating.
    /// `O(|text|)`.
    pub fn parse(text: &'a str) -> Option<Self> {
        // A scheme holds no `:`; a single scan avoids building a substring
        // searcher for `://`.
        let (scheme, rest) = text.split_once(':')?;
        if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let authority = rest.strip_prefix("//")?;
        if authority
            .bytes()
            .any(|b| !b.is_ascii_graphic() || matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
        {
            return None;
        }
        let (host, port) = match authority.rfind(':') {
            Some(colon) if !authority[colon..].contains(']') => {
                let port = &authority[colon + 1..];
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (&authority[..colon], Some(port.parse().ok()?))
            }
            _ => (authority, None),
        };
        (!host.is_empty()).then_some(Self { scheme, host, port })
    }
}

/// An exact `http(s)` origin in the form browsers send: `scheme://host[:port]`
/// with a lowercase host and without the scheme's default port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Origin(Box<str>);

/// Why a text is not an [`Origin`]. The text says what to write instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OriginError {
    /// Not `http(s)://` and a non-empty authority without path, query,
    /// fragment, user info, whitespace or CSP delimiter.
    #[error(
        "the origin must be scheme, host and optional port, like http://localhost:3000 (no path)"
    )]
    Shape,
    /// A `*` in the host: an exact origin has none.
    #[error("wildcards are not supported: list each origin (browsers send exact origins)")]
    Wildcard,
    /// Uppercase letters in the host.
    #[error("browsers send the host in lowercase, so this never matches; write {lower}")]
    Uppercase {
        /// The lowercase form.
        lower: String,
    },
    /// The scheme's default port, which browsers leave out.
    #[error("browsers leave out the scheme's default port, so this never matches; write {bare}")]
    DefaultPort {
        /// The form without it.
        bare: String,
    },
}

/// The default port of an `http` origin.
const HTTP_DEFAULT_PORT: u16 = 80;
/// The default port of an `https` origin.
const HTTPS_DEFAULT_PORT: u16 = 443;

/// Whether `host` carries a CSP delimiter (`;`, `,`, `'`, `"`).
fn has_csp_delimiter(host: &str) -> bool {
    host.bytes()
        .any(|b| matches!(b, b';' | b',' | b'\'' | b'"'))
}

impl Origin {
    /// The default port browsers omit for `scheme`: `80` for `"http"`,
    /// `443` for `"https"`, and `None` for any other scheme.
    pub const fn default_port(scheme: &str) -> Option<u16> {
        match scheme.as_bytes() {
            b"http" => Some(HTTP_DEFAULT_PORT),
            b"https" => Some(HTTPS_DEFAULT_PORT),
            _ => None,
        }
    }

    /// Whether `port` is a default HTTP(S) port (`80` or `443`).
    pub const fn is_default_http_port(port: u16) -> bool {
        matches!(port, HTTP_DEFAULT_PORT | HTTPS_DEFAULT_PORT)
    }

    /// Parses `text`, which must already be an origin as browsers send it.
    pub fn parse(text: &str) -> Result<Self, OriginError> {
        let Some(parts) = OriginParts::parse(text) else {
            if let Some(parts) = text.strip_suffix(":*").and_then(OriginParts::parse)
                && Self::default_port(parts.scheme).is_some()
                && parts.port.is_none()
                && !has_csp_delimiter(parts.host)
            {
                return Err(OriginError::Wildcard);
            }
            return Err(OriginError::Shape);
        };
        let default_port = Self::default_port(parts.scheme).ok_or(OriginError::Shape)?;
        if has_csp_delimiter(parts.host) {
            return Err(OriginError::Shape);
        }
        if parts.host.contains('*') {
            return Err(OriginError::Wildcard);
        }
        if parts.host.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(OriginError::Uppercase {
                lower: text.to_ascii_lowercase(),
            });
        }
        if parts.port == Some(default_port) {
            return Err(OriginError::DefaultPort {
                bare: format!("{}://{}", parts.scheme, parts.host),
            });
        }
        Ok(Self(text.into()))
    }

    /// The origin of `url`: its scheme and authority, which must parse as an
    /// [`Origin`]. `url` must be visible ASCII without a fragment; its path
    /// and query, if any, are dropped.
    pub fn of_url(url: &str) -> Result<Self, OriginError> {
        if !url.bytes().all(|b| b.is_ascii_graphic()) || url.contains('#') {
            return Err(OriginError::Shape);
        }
        let after_scheme = url.find("://").map_or(0, |at| at + "://".len());
        let end = url[after_scheme..]
            .find(['/', '?'])
            .map_or(url.len(), |at| after_scheme + at);
        Self::parse(&url[..end])
    }

    /// The origin's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Origin {
    type Err = OriginError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl AsRef<str> for Origin {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Looks an origin up by a header's text without allocating (`BTreeSet<Origin>`
/// `contains(&str)`): equal text means equal origin.
impl Borrow<str> for Origin {
    fn borrow(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, OriginError};

    fn parse(text: &str) -> Result<Origin, OriginError> {
        text.parse()
    }

    #[test]
    fn exact_browser_origins_parse_to_themselves() {
        for good in [
            "http://localhost:3000",
            "https://studio.example.com",
            "http://[::1]:8080",
            "https://a.test:80",
            "http://127.0.0.1:3333",
        ] {
            assert_eq!(parse(good).map(|o| o.to_string()), Ok(good.to_owned()));
        }
    }

    #[test]
    fn anything_but_scheme_host_and_port_is_the_wrong_shape() {
        for bad in [
            "",
            "localhost:3000",
            "//a.test",
            "http://",
            "http://localhost:",
            "http://localhost:3000/",
            "http://a/b",
            "http://a?x",
            "http://a#x",
            "http://u@host",
            "ftp://host",
            "HTTP://host",
            "javascript:alert(1)",
            "http://host name",
            "http://a.test\\evil.test",
            "http://a.test;script-src",
            "http://a.test,b.test",
            "http://a.test'unsafe-inline'",
            "http://a.test\"evil\"",
            "http://a.test\t",
            "http://a.test:99999",
            "http://a.test:abc",
            "http://a.test:+80",
        ] {
            assert_eq!(parse(bad), Err(OriginError::Shape), "{bad:?}");
        }
    }

    /// Origins no browser ever sends are refused, saying what to write.
    #[test]
    fn origins_that_can_never_match_are_refused_with_the_fix() {
        assert_eq!(parse("http://*"), Err(OriginError::Wildcard));
        assert_eq!(parse("https://*.example.com"), Err(OriginError::Wildcard));
        assert_eq!(parse("http://localhost:*"), Err(OriginError::Wildcard));
        assert_eq!(
            parse("http://Localhost:3000"),
            Err(OriginError::Uppercase {
                lower: "http://localhost:3000".to_owned()
            })
        );
        for (with_port, bare) in [
            ("http://localhost:80", "http://localhost"),
            (
                "https://studio.example.com:443",
                "https://studio.example.com",
            ),
        ] {
            let error = parse(with_port).unwrap_err();
            assert_eq!(
                error,
                OriginError::DefaultPort {
                    bare: bare.to_owned()
                }
            );
            assert!(error.to_string().contains(&format!("write {bare}")));
        }
    }

    #[test]
    fn a_url_origin_is_its_scheme_and_authority() {
        for (url, origin) in [
            ("http://localhost:3333/studio?x=1", "http://localhost:3333"),
            ("http://localhost:3333?x=1", "http://localhost:3333"),
            ("https://a.test", "https://a.test"),
            ("https://a.test/", "https://a.test"),
        ] {
            assert_eq!(Origin::of_url(url).unwrap().as_str(), origin, "{url}");
        }
        for bad in [
            "javascript:alert(1)",
            "http://",
            "http://a.test/#x",
            "http://a.test/ b",
            "http://a.test\r\n",
            "http://a.test\t/",
            "//a.test",
            "http://localhost:3333@evil.test/",
            "http://a.test\\evil.test/",
            "http://a.test;script-src/",
            "http://a.test,b.test/",
            "http://a.test'unsafe-inline'/",
            "http://a.test\"evil\"/",
        ] {
            assert_eq!(Origin::of_url(bad), Err(OriginError::Shape), "{bad:?}");
        }
        assert!(matches!(
            Origin::of_url("http://Studio.test/x"),
            Err(OriginError::Uppercase { .. })
        ));
    }

    #[test]
    fn a_header_text_finds_its_origin_in_a_set() {
        let set = std::collections::BTreeSet::from([parse("http://a.test").unwrap()]);
        assert!(set.contains("http://a.test"));
        assert!(!set.contains("http://b.test"));
    }
}
