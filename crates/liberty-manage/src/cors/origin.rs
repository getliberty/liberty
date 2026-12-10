//! A project's CORS origin as stored: parsed and normalised once, the way the
//! Sanity CLI's `filterAndValidateOrigin` normalises it before sending
//! (MGMT-R §3.1), so every front end stores the same text.

use std::borrow::Cow;
use std::fmt;

use liberty_core::{KeyColumnBounds, Origin};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use url::Url;

use super::pattern::{OriginPattern, PortPattern};

/// The text the CLI puts in place of a host `*` while the URL parser runs
/// (`filterAndValidateOrigin.ts`). Taking the same text keeps the parser's
/// output (IDNA, lowercasing) identical to the CLI's for every wildcard host.
const WILDCARD_PLACEHOLDER: &str = "a-wild-card-r3pl4c3m3n7-a";

/// The origins taken literally: every origin, pages opened from local
/// files, and the opaque origin browsers send as `null`.
const BLANKET: &str = "*";
const LOCAL_FILES: &str = "file:///*";
const OPAQUE: &str = "null";

/// The shape of every other origin [`CorsOrigin::parse`] takes, as an
/// ECMAScript pattern: a scheme and an authority without user info, path,
/// query or fragment; a trailing `/` aside. Wildcards (`*.example.com`,
/// `:*`) fit; the parser decides the host and port.
const URL_SHAPE: &str = "[A-Za-z][A-Za-z0-9+.-]*://[^/?#@\\s]+/?";

/// An allowed origin of a project, normalised: `*`, `null`, `file:///*`, or
/// `<scheme>://<host>[:<port>]` whose host may hold `*` (one label, or part
/// of one) and whose port may be `*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsOrigin {
    text: Box<str>,
    kind: OriginKind,
}

/// What an origin matches; [`super::OriginSet`] files each kind apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OriginKind {
    /// `*`: every origin.
    Blanket,
    /// `file:///*`: pages opened from local files.
    LocalFiles,
    /// One origin, matched by its text (`null` included).
    Exact,
    /// Wildcards in the host or the port.
    Pattern(OriginPattern),
}

/// Why an origin was refused. The text says what is wrong and what to send.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OriginError {
    /// The origin is empty or only whitespace.
    #[error("The origin is empty; send one like https://some.host")]
    Blank,
    /// Not `<scheme>://<host>[:<port>]`: no protocol, no host, a path, a
    /// query, a fragment, user info or a misplaced `:*`.
    #[error(
        "Invalid origin \"{origin}\", must include protocol (https://some.host) and nothing after the host and port"
    )]
    Invalid {
        /// The origin as sent.
        origin: String,
    },
    /// A `file://` origin other than `file:///*`.
    #[error("Only a local file wildcard is currently allowed: file:///*")]
    LocalFileNotWildcard,
    /// `*` with credentials: every website could act as a logged-in visitor.
    #[error(
        "A blanket wildcard origin \"*\" cannot allow credentials. Set allowCredentials to false, or use a specific origin."
    )]
    BlanketWildcardWithCredentials,
    /// Longer than [`KeyColumnBounds::MAX_CORS_ORIGIN_BYTES`] bytes (either
    /// as sent or after normalisation).
    #[error("The origin is {len} bytes long; at most {max} bytes are allowed")]
    TooLong {
        /// The origin's length in bytes.
        len: usize,
        /// The maximum allowed length in bytes.
        max: usize,
    },
}

impl CorsOrigin {
    /// Parses and normalises `text` (MGMT-R §3.1): host lowercased and
    /// IDNA-encoded, a trailing `/` dropped, `:80` and `:443` dropped for
    /// `http` and `https`, wildcards kept. A path, query, fragment or user
    /// info is refused, as Sanity's projects API refuses a path. Both the
    /// input as sent and the normalised text must stay within
    /// [`KeyColumnBounds::MAX_CORS_ORIGIN_BYTES`].
    pub fn parse(text: &str) -> Result<Self, OriginError> {
        check_len(text.len())?;
        let kind = match text {
            BLANKET => OriginKind::Blanket,
            LOCAL_FILES => OriginKind::LocalFiles,
            OPAQUE => OriginKind::Exact,
            _ if text.trim().is_empty() => return Err(OriginError::Blank),
            _ if text.starts_with("file://") => return Err(OriginError::LocalFileNotWildcard),
            _ => return Self::parse_url(text),
        };
        Ok(Self {
            text: text.into(),
            kind,
        })
    }

    /// The normalised text, as stored and as answered by `cors list`.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(super) fn kind(&self) -> &OriginKind {
        &self.kind
    }

    fn parse_url(text: &str) -> Result<Self, OriginError> {
        let invalid = || OriginError::Invalid {
            origin: text.to_owned(),
        };
        if text.to_ascii_lowercase().contains(WILDCARD_PLACEHOLDER) {
            return Err(invalid());
        }
        let (url, any_port) =
            parse_port_wildcard(&replace_host_wildcards(text)).ok_or_else(invalid)?;
        let beyond_origin = !matches!(url.path(), "" | "/")
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some();
        let host = url
            .host_str()
            .filter(|host| !host.is_empty() && !beyond_origin)
            .ok_or_else(invalid)?
            .replace(WILDCARD_PLACEHOLDER, "*");
        let scheme = url.scheme();
        let port = match url.port() {
            _ if any_port => PortPattern::Any,
            Some(port)
                if Origin::default_port(scheme).is_some() && Origin::is_default_http_port(port) =>
            {
                PortPattern::Default
            }
            Some(port) => PortPattern::Exact(port),
            None => PortPattern::Default,
        };
        let text = format!("{scheme}://{host}{port}");
        check_len(text.len())?;
        let kind = if port == PortPattern::Any || host.contains('*') {
            OriginKind::Pattern(OriginPattern::new(scheme, &host, port))
        } else {
            OriginKind::Exact
        };
        Ok(Self {
            text: text.into(),
            kind,
        })
    }
}

impl fmt::Display for CorsOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The command inputs' schema of an origin as sent (trimmed): one of the
/// literals or the URL shape, within the stored length. It refuses what
/// the parser refuses for its shape alone; the parser has the last word.
impl JsonSchema for CorsOrigin {
    fn schema_name() -> Cow<'static, str> {
        "CorsOrigin".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let literals = [BLANKET, LOCAL_FILES, OPAQUE].map(regex_literal).join("|");
        json_schema!({
            "type": "string",
            "pattern": format!("^(?:{literals}|{URL_SHAPE})$"),
            "minLength": 1,
            "maxLength": KeyColumnBounds::MAX_CORS_ORIGIN_BYTES,
        })
    }
}

/// `text` as a pattern that matches it alone: ECMAScript's syntax
/// characters escaped. `O(n)`.
fn regex_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "^$\\.*+?()[]{}|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn check_len(len: usize) -> Result<(), OriginError> {
    let max = KeyColumnBounds::MAX_CORS_ORIGIN_BYTES;
    if len > max {
        return Err(OriginError::TooLong { len, max });
    }
    Ok(())
}

/// Every `*` not preceded by `:` becomes the placeholder, as in the CLI's
/// `replaceAll(/([^:])\*/g, …)` (which leaves the second `*` of `**` raw;
/// its parser keeps a raw `*`, so the output is the same). `O(n)`.
fn replace_host_wildcards(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = None;
    for c in text.chars() {
        if c == '*' && previous.is_some_and(|p| p != ':') {
            out.push_str(WILDCARD_PLACEHOLDER);
        } else {
            out.push(c);
        }
        previous = Some(c);
    }
    out
}

/// Parses `text` with the WHATWG URL parser, reading a `:*` in the port
/// position as the port wildcard; a `:*` anywhere else is refused.
///
/// The CLI swaps `:*` for the port `:7777777`, which the URL parser refuses
/// (above 65535), so the CLI cannot add the port wildcard that Sanity's docs
/// describe (`http://localhost:*`; MGMT-R §3.1). Here the port position is
/// found by parsing twice: with the `:*` removed (no port) and with a probe
/// port in its place (that port).
fn parse_port_wildcard(text: &str) -> Option<(Url, bool)> {
    const PROBE: u16 = 1;
    let Some((head, tail)) = text.split_once(":*") else {
        return Some((Url::parse(text).ok()?, false));
    };
    let without = Url::parse(&format!("{head}{tail}")).ok()?;
    let probed = Url::parse(&format!("{head}:{PROBE}{tail}")).ok()?;
    (without.port().is_none() && probed.port() == Some(PROBE)).then_some((without, true))
}

#[cfg(test)]
mod tests {
    use liberty_core::KeyColumnBounds;

    use super::{BLANKET, CorsOrigin, LOCAL_FILES, OPAQUE, OriginError, regex_literal};

    const MAX: usize = KeyColumnBounds::MAX_CORS_ORIGIN_BYTES;

    /// Builds an `https://` origin whose normalised form is `total` bytes long
    /// (60-byte ASCII labels separated by `.`).
    fn https_origin_of_len(total: usize) -> String {
        let mut out = String::from("https://");
        let host_len = total - out.len();
        let mut remaining = host_len;
        while remaining > 0 {
            if out.len() > "https://".len() {
                out.push('.');
                remaining -= 1;
            }
            let take = if remaining > 61 { 60 } else { remaining };
            for _ in 0..take {
                out.push('a');
            }
            remaining -= take;
        }
        assert_eq!(out.len(), total);
        out
    }

    #[test]
    fn origin_at_the_byte_cap_is_accepted() {
        let https = https_origin_of_len(MAX);
        let parsed = CorsOrigin::parse(&https).unwrap();
        assert_eq!(parsed.as_str(), https);
        assert_eq!(parsed.as_str().len(), MAX);

        let custom = format!("chrome-extension://{}", "a".repeat(MAX - 19));
        assert_eq!(custom.len(), MAX);
        let parsed_custom = CorsOrigin::parse(&custom).unwrap();
        assert_eq!(parsed_custom.as_str().len(), MAX);

        let wildcard = format!("https://*.{}", &https["https://".len() + 2..]);
        assert_eq!(wildcard.len(), MAX);
        let parsed_wildcard = CorsOrigin::parse(&wildcard).unwrap();
        assert_eq!(parsed_wildcard.as_str().len(), MAX);
    }

    #[test]
    fn raw_origin_over_the_byte_cap_is_refused() {
        let over = https_origin_of_len(MAX + 1);
        let err = CorsOrigin::parse(&over).unwrap_err();
        assert_eq!(
            err,
            OriginError::TooLong {
                len: MAX + 1,
                max: MAX,
            }
        );
        let message = err.to_string();
        assert!(message.contains(&MAX.to_string()), "{message}");
        assert!(message.contains(&(MAX + 1).to_string()), "{message}");
        assert!(!message.contains("https://"), "never echo overlong origin");

        // Even blank or file:// inputs over the cap fail with TooLong before scanning.
        let huge_blank = " ".repeat(MAX + 1);
        assert_eq!(
            CorsOrigin::parse(&huge_blank),
            Err(OriginError::TooLong {
                len: MAX + 1,
                max: MAX,
            })
        );

        // A shrinkable 2,049-byte input (dropping trailing `/` would land at MAX) is
        // still refused raw so unparsed input size stays O(1)-bounded.
        let shrinkable = format!("{}/", https_origin_of_len(MAX));
        assert_eq!(shrinkable.len(), MAX + 1);
        assert_eq!(
            CorsOrigin::parse(&shrinkable),
            Err(OriginError::TooLong {
                len: MAX + 1,
                max: MAX,
            })
        );
    }

    #[test]
    fn origin_expanding_past_cap_under_idna_is_refused() {
        // Each `ä.` is 3 UTF-8 bytes raw and expands to `xn--4ca.` (8 ASCII bytes).
        // 255 repetitions + `https://` (8) + `ch` (2) = 775 raw bytes, 2050 normalised bytes.
        let idna_over = format!("https://{}ch", "ä.".repeat(255));
        assert!(idna_over.len() <= MAX, "raw fits: {}", idna_over.len());
        let expected_len = "https://".len() + 255 * "xn--4ca.".len() + "ch".len();
        assert!(expected_len > MAX);
        assert_eq!(
            CorsOrigin::parse(&idna_over),
            Err(OriginError::TooLong {
                len: expected_len,
                max: MAX,
            })
        );

        // One label shorter + exact padding lands right at MAX and is accepted.
        let prefix = format!("https://{}", "ä.".repeat(254));
        let prefix_norm_len = "https://".len() + 254 * "xn--4ca.".len();
        let exact = format!("{prefix}{}", "a".repeat(MAX - prefix_norm_len));
        assert!(exact.len() <= MAX);
        let parsed = CorsOrigin::parse(&exact).unwrap();
        assert_eq!(parsed.as_str().len(), MAX);
    }

    #[test]
    fn non_special_origin_expanding_past_cap_under_percent_encoding_is_refused() {
        // Non-special schemes percent-encode non-ASCII bytes in opaque hosts:
        // `ä` (2 UTF-8 bytes) becomes `%C3%A4` (6 ASCII bytes).
        let opaque_over = format!("custom://{}", "ä".repeat(341));
        assert!(opaque_over.len() <= MAX, "raw fits: {}", opaque_over.len());
        let expected_len = "custom://".len() + 341 * "%C3%A4".len();
        assert!(expected_len > MAX);
        assert_eq!(
            CorsOrigin::parse(&opaque_over),
            Err(OriginError::TooLong {
                len: expected_len,
                max: MAX,
            })
        );
    }

    #[test]
    fn the_schema_literals_are_the_parsed_ones_escaped() {
        for literal in [BLANKET, LOCAL_FILES, OPAQUE] {
            assert_eq!(CorsOrigin::parse(literal).unwrap().as_str(), literal);
        }
        assert_eq!(regex_literal(LOCAL_FILES), "file:///\\*");
        assert_eq!(regex_literal("a.b+(c)"), "a\\.b\\+\\(c\\)");
    }

    #[test]
    fn exact_http_cors_origins_agree_with_core_origin() {
        for input in [
            "https://Example.com:443/",
            "http://localhost:80",
            "https://example.com:8443",
            "http://[::1]:3000",
            "https://bücher.ch",
            "http://0x7f.1",
        ] {
            let cors = CorsOrigin::parse(input).unwrap();
            let exact = liberty_core::Origin::parse(cors.as_str()).unwrap();
            assert_eq!(exact.as_str(), cors.as_str(), "{input}");
        }
    }
}
