//! Post-login redirect validation and `Location` builder ([`LoginRedirect`])
//! shared by password login and [`DevLogin`](crate::DevLogin).
//!
//! **Security (human review: auth):**
//! - `LoginRedirect::Fragment` (`type=dual`, `type=cookie`, omitted, or
//!   `withSid=true`) validates the target origin against the caller-supplied
//!   CORS allowlist callback before issuing a `sid`, and places the `sid` only
//!   in the URL fragment (`<origin>#sid=<sid>`).
//! - `LoginRedirect::UrlParam` (`type=token` without `withSid=true`, Sanity
//!   CLI) accepts strictly loopback `http://localhost:<port>`,
//!   `http://127.0.0.1:<port>`, or `http://[::1]:<port>` (rejecting `https`,
//!   non-http schemes, userinfo, query strings, fragments, backslashes,
//!   non-loopback hosts, and missing/zero/invalid ports) and redirects to
//!   `<origin>?url=<percent-encoded fetch_url?sid=<sid>>`.
//! - Both variants expose [`LoginRedirect::origin`], guaranteed free of CSP
//!   delimiters (`@`, `\`, `;`, `,`, `'`, `"`, whitespace, control chars) so
//!   the login page can safely emit `form-action 'self' <origin>`.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use liberty_core::{Origin, OriginError};

use super::store::SessionId;

/// RFC 3986 unreserved characters left unescaped in query values (`-`, `.`, `_`, `~`).
const QUERY_VALUE_ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Why a login redirect request (`origin` / `type`) was rejected (400).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedirectError {
    /// The `type` parameter was neither `dual`, `cookie`, nor `token`.
    #[error("unsupported login type {0:?}; expected \"dual\", \"cookie\" or \"token\"")]
    UnsupportedType(String),
    /// The `origin` URL has no exact origin ([`Origin::of_url`]: not
    /// visible ASCII, not http(s), a fragment, user info, a CSP delimiter, an
    /// uppercase host, a default port or a wildcard).
    #[error("`origin` must be an http(s) URL without a fragment, got {url:?}: {reason}")]
    InvalidOrigin {
        /// The `origin` field as sent.
        url: String,
        /// Why its origin is not exact.
        reason: OriginError,
    },
    /// The `origin` is not in the project's CORS allowlist (`type=dual`).
    #[error("{origin} is not an allowed CORS origin; add it to the project allowlist")]
    OriginNotAllowed {
        /// The extracted `scheme://authority` origin.
        origin: String,
    },
    /// A `type=token` (CLI) callback URL was not strictly
    /// `http://localhost:<port>`, `http://127.0.0.1:<port>`, or
    /// `http://[::1]:<port>`.
    #[error(
        "CLI callback `origin` must be http://localhost:<port>, http://127.0.0.1:<port>, or http://[::1]:<port>, got {0:?}"
    )]
    NonLoopbackCallback(String),
}

/// A validated post-login redirect target: the single builder shared by
/// password login and [`DevLogin`](crate::DevLogin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginRedirect {
    /// Studio redirect (`type=dual`, `type=cookie`, omitted, or `withSid=true`):
    /// `<target>#sid=<sid>`.
    Fragment {
        /// Validated return URL without fragment.
        target: String,
        /// The exact, CSP-safe origin of `target`.
        origin: Origin,
    },
    /// Sanity CLI redirect (`type=token` without `withSid=true`):
    /// `<target>?url=<percent-encoded fetch_base_url?sid=<sid>>`.
    UrlParam {
        /// Validated loopback callback URL without query or fragment.
        target: String,
        /// Extracted, CSP-safe loopback `http://host:port` origin of `target`.
        origin: String,
    },
}

impl LoginRedirect {
    /// Validates `target` (`origin` query/form field) according to `login_type`
    /// and `with_sid`.
    ///
    /// For Studio redirects (`Fragment`), calls `allow_origin(origin)` with
    /// `target`'s [`Origin`]. For CLI redirects (`UrlParam`), enforces
    /// strict `http://localhost:<port>`, `http://127.0.0.1:<port>`, or
    /// `http://[::1]:<port>` loopback.
    pub fn validate(
        target: &str,
        login_type: Option<&str>,
        with_sid: Option<&str>,
        allow_origin: impl FnOnce(&Origin) -> bool,
    ) -> Result<Self, RedirectError> {
        let is_cli_token = match login_type {
            None | Some("dual" | "cookie") => false,
            Some("token") => with_sid != Some("true"),
            Some(other) => return Err(RedirectError::UnsupportedType(other.to_owned())),
        };
        if is_cli_token {
            let origin = validate_loopback_callback(target)?;
            Ok(Self::UrlParam {
                target: target.to_owned(),
                origin: origin.to_owned(),
            })
        } else {
            let origin = Origin::of_url(target).map_err(|reason| RedirectError::InvalidOrigin {
                url: target.to_owned(),
                reason,
            })?;
            if !allow_origin(&origin) {
                return Err(RedirectError::OriginNotAllowed {
                    origin: origin.to_string(),
                });
            }
            Ok(Self::Fragment {
                target: target.to_owned(),
                origin,
            })
        }
    }

    /// The validated `scheme://authority` origin, guaranteed free of CSP
    /// delimiters (`@`, `\`, `;`, `,`, `'`, `"`, whitespace, control chars).
    pub fn origin(&self) -> &str {
        match self {
            Self::Fragment { origin, .. } => origin.as_str(),
            Self::UrlParam { origin, .. } => origin,
        }
    }

    /// Formats the `Location` header value for this validated redirect using
    /// `sid` and the request's absolute `/auth/fetch` base URL (without query).
    pub fn build_location(&self, sid: &SessionId, fetch_base_url: &str) -> String {
        match self {
            Self::Fragment { target, .. } => format!("{target}#sid={}", sid.as_str()),
            Self::UrlParam { target, .. } => {
                let fetch_url = format!("{fetch_base_url}?sid={}", sid.as_str());
                let encoded = utf8_percent_encode(&fetch_url, QUERY_VALUE_ENCODE);
                format!("{target}?url={encoded}")
            }
        }
    }
}

/// Validates that `url` is strictly `http://localhost:<port>[/<path>]`,
/// `http://127.0.0.1:<port>[/<path>]`, or `http://[::1]:<port>[/<path>]`, with
/// a non-zero decimal `u16` port, no userinfo (`@`), no backslashes, no query
/// string (`?`), and no fragment (`#`), returning its `http://host:port` origin.
fn validate_loopback_callback(url: &str) -> Result<&str, RedirectError> {
    let reject = || RedirectError::NonLoopbackCallback(url.to_owned());
    if !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains('#')
        || url.contains('?')
        || url.contains('\\')
    {
        return Err(reject());
    }
    let rest = url.strip_prefix("http://").ok_or_else(reject)?;
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err(reject());
    }
    let (host, port_str) = authority.rsplit_once(':').ok_or_else(reject)?;
    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return Err(reject());
    }
    if parse_nonzero_port(port_str).is_none() {
        return Err(reject());
    }
    Ok(&url[.."http://".len() + authority_end])
}

/// Parses a strictly decimal, non-zero `u16` port with no leading zeros or sign.
fn parse_nonzero_port(port_str: &str) -> Option<u16> {
    if port_str.is_empty() || port_str.starts_with('0') {
        return None;
    }
    port_str.bytes().try_fold(0_u16, |acc, byte| {
        let digit = byte.checked_sub(b'0').filter(|&d| d < 10)?;
        acc.checked_mul(10)?.checked_add(u16::from(digit))
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use liberty_core::AuthLimits;

    use super::*;
    use crate::sid_exchange::store::SidExchange;

    #[test]
    fn login_redirect_fragment_checks_allowlist_and_builds_hash() {
        let exchange = SidExchange::from_limits(&AuthLimits::DEFAULT, 4);
        let sid = exchange.issue((), Instant::now()).unwrap();

        let redirect = LoginRedirect::validate(
            "http://localhost:3333/studio",
            Some("dual"),
            None,
            |origin| origin.as_str() == "http://localhost:3333",
        )
        .unwrap();
        assert_eq!(redirect.origin(), "http://localhost:3333");
        assert_eq!(
            redirect.build_location(&sid, "http://p1.localhost/v1/auth/fetch"),
            format!("http://localhost:3333/studio#sid={}", sid.as_str())
        );

        // Studio `type=token&withSid=true` also uses fragment mode.
        let with_sid = LoginRedirect::validate(
            "http://localhost:3333/studio",
            Some("token"),
            Some("true"),
            |origin| origin.as_str() == "http://localhost:3333",
        )
        .unwrap();
        assert!(matches!(with_sid, LoginRedirect::Fragment { .. }));
        assert_eq!(with_sid.origin(), "http://localhost:3333");

        let denied =
            LoginRedirect::validate("http://evil.test/studio", Some("dual"), None, |origin| {
                origin.as_str() == "http://localhost:3333"
            });
        assert!(matches!(
            denied,
            Err(RedirectError::OriginNotAllowed { .. })
        ));

        let bad_type =
            LoginRedirect::validate("http://localhost:3333", Some("bogus"), None, |_| true);
        assert!(matches!(bad_type, Err(RedirectError::UnsupportedType(_))));
    }

    #[test]
    fn login_redirect_cli_url_param_enforces_strict_loopback() {
        let exchange = SidExchange::from_limits(&AuthLimits::DEFAULT, 4);
        let sid = exchange.issue((), Instant::now()).unwrap();

        for (valid, expected_origin) in [
            ("http://localhost:4321/callback", "http://localhost:4321"),
            ("http://127.0.0.1:4321/callback", "http://127.0.0.1:4321"),
            ("http://[::1]:4321/callback", "http://[::1]:4321"),
            ("http://localhost:80", "http://localhost:80"),
            ("http://127.0.0.1:65535/auth/cb", "http://127.0.0.1:65535"),
            ("http://[::1]:65535", "http://[::1]:65535"),
        ] {
            let redirect = LoginRedirect::validate(valid, Some("token"), None, |_| false).unwrap();
            assert_eq!(redirect.origin(), expected_origin);
            let location =
                redirect.build_location(&sid, "http://p1.localhost:7350/v2026-11-24/auth/fetch");
            let expected_fetch = format!(
                "http%3A%2F%2Fp1.localhost%3A7350%2Fv2026-11-24%2Fauth%2Ffetch%3Fsid%3D{}",
                sid.as_str()
            );
            assert_eq!(location, format!("{valid}?url={expected_fetch}"));
        }

        for invalid in [
            "https://localhost:4321/callback",
            "https://127.0.0.1:4321/callback",
            "https://[::1]:4321/callback",
            "http://localhost/callback",
            "http://127.0.0.1/callback",
            "http://[::1]/callback",
            "http://localhost:0/callback",
            "http://[::1]:0/callback",
            "http://localhost:04321/callback",
            "http://[::1]:04321/callback",
            "http://localhost:99999/callback",
            "http://localhost:+4321/callback",
            "http://evil.test:4321/callback",
            "http://localhost.evil.test:4321/callback",
            "http://127.0.0.2:4321/callback",
            "http://[::2]:4321/callback",
            "http://[::ffff:127.0.0.1]:4321/callback",
            "http://localhost:4321@evil.test/callback",
            "http://[::1]:4321@evil.test/callback",
            "http://user@localhost:4321/callback",
            "http://localhost:4321/callback?url=http://evil.test",
            "http://localhost:4321/callback#frag",
            "http://localhost:4321\\@evil.test/callback",
            "javascript:alert(1)",
        ] {
            let result = LoginRedirect::validate(invalid, Some("token"), None, |_| true);
            assert!(
                matches!(result, Err(RedirectError::NonLoopbackCallback(_))),
                "expected NonLoopbackCallback for {invalid:?}, got {result:?}"
            );
        }
    }

    /// A Studio redirect's origin is an exact [`Origin`]: an origin no
    /// browser sends (uppercase host, default port, wildcard, user info) is
    /// an invalid `origin`, never offered to the allowlist.
    #[test]
    fn a_studio_redirect_needs_an_exact_origin() {
        for bad in [
            "http://Localhost:3333/studio",
            "http://localhost:80/studio",
            "https://a.test:443/",
            "http://*.test/",
            "http://localhost:3333@evil.test/",
            "http://a.test/#x",
        ] {
            let result = LoginRedirect::validate(bad, Some("dual"), None, |_| {
                panic!("{bad:?} reached the allowlist")
            });
            assert!(
                matches!(&result, Err(RedirectError::InvalidOrigin { url, .. }) if url == bad),
                "{bad}: {result:?}"
            );
        }
    }
}
