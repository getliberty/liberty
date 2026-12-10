//! A delivery URL. Whether its host may be reached is the
//! [`NetworkPolicy`](super::NetworkPolicy)'s decision on the resolved
//! addresses, at delivery. URLs may carry credentials (userinfo, a token
//! in the query): `Debug` and errors never show them.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use url::Url;

/// The longest URL accepted, in bytes. Sanity publishes no limit; 2048 is
/// the common practical bound (unverified: settle with fixture
/// `mgmt-hook-url-length`).
const MAX_URL_BYTES: usize = 2048;

/// The schemes a delivery may use.
const SCHEMES: [&str; 2] = ["http", "https"];

/// A delivery URL: absolute, `http` or `https` (so with a host), at most
/// [`MAX_URL_BYTES`] long.
#[derive(Clone, PartialEq, Eq)]
pub struct TargetUrl(Url);

/// Why a text is not a [`TargetUrl`]. Carries no URL text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TargetUrlError {
    /// Longer than [`MAX_URL_BYTES`].
    #[error("webhook url is {0} bytes long; at most {MAX_URL_BYTES} are allowed")]
    TooLong(usize),
    /// Not an absolute URL.
    #[error("webhook url is not a valid absolute URL: {0}")]
    Parse(#[source] url::ParseError),
    /// Another scheme than `http` or `https`.
    #[error("webhook url must use http or https")]
    NotHttp,
}

impl TargetUrl {
    /// The host. Always `Some`: `try_from` refuses a URL without one;
    /// `url` hands it out only as an `Option`.
    pub fn host(&self) -> Option<url::Host<&str>> {
        self.0.host()
    }

    /// The URL, credentials included: for the HTTP client only.
    pub fn as_url(&self) -> &Url {
        &self.0
    }
}

impl TryFrom<&str> for TargetUrl {
    type Error = TargetUrlError;

    fn try_from(text: &str) -> Result<Self, Self::Error> {
        if text.len() > MAX_URL_BYTES {
            return Err(TargetUrlError::TooLong(text.len()));
        }
        let url = Url::parse(text).map_err(TargetUrlError::Parse)?;
        // `url` gives every http(s) URL a host, or refuses to parse it.
        if !SCHEMES.contains(&url.scheme()) {
            return Err(TargetUrlError::NotHttp);
        }
        match url.host() {
            Some(url::Host::Domain(_) | url::Host::Ipv4(_) | url::Host::Ipv6(_)) => Ok(Self(url)),
            None => Err(TargetUrlError::NotHttp),
        }
    }
}

/// The command inputs' schema of a URL as a person types it: one of
/// [`SCHEMES`] in any case, `://` and a host, within [`MAX_URL_BYTES`].
/// The parser has the last word (and reach is checked when it is stored).
impl JsonSchema for TargetUrl {
    fn schema_name() -> Cow<'static, str> {
        "TargetUrl".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let schemes = SCHEMES.map(any_case).join("|");
        json_schema!({
            "type": "string",
            "pattern": format!("^(?:{schemes})://[^/?#\\s]"),
            "minLength": 1,
            "maxLength": MAX_URL_BYTES,
        })
    }
}

/// A pattern matching the ASCII letters of `word` in either case. `O(n)`.
fn any_case(word: &str) -> String {
    let mut out = String::with_capacity(4 * word.len());
    for c in word.chars() {
        out.extend(['[', c.to_ascii_uppercase(), c.to_ascii_lowercase(), ']']);
    }
    out
}

/// Scheme, host, port and path: no userinfo, query or fragment.
impl fmt::Debug for TargetUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = &self.0;
        write!(f, "TargetUrl({}://", url.scheme())?;
        if let Some(host) = url.host() {
            write!(f, "{host}")?;
        }
        if let Some(port) = url.port() {
            write!(f, ":{port}")?;
        }
        write!(f, "{})", url.path())
    }
}
