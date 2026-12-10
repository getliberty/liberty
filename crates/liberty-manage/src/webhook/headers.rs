//! A hook's custom headers: added to every delivery, often carrying a
//! token. Values never print in `Debug` and do not serialize: the store
//! keeps them sealed (`headers_sealed`, as a `header_block`). Names are
//! kept here as lowercased [`HeaderName`]s; the webhooks API answers them
//! as sent, which `header_block` keeps.
//!
//! A value's bytes live in one zeroizing buffer ([`Bytes::from_owner`]),
//! which `http` checks in place and shares with every request it is
//! added to: no copy outlives the last request, and the last owner wipes
//! it. (The HTTP client's own write buffer is outside this crate.)

use bytes::Bytes;
use http::header::{InvalidHeaderName, InvalidHeaderValue};
use http::{HeaderMap, HeaderName, HeaderValue};
use liberty_wire::manage::hooks::HookHeaders;
use zeroize::Zeroizing;

/// The most bytes a hook's custom header names and values may take
/// together (`D:hooks-api`: "≤ 2 kB"; unverified: settle with fixture
/// `mgmt-hook-header-limits` how Sanity counts them).
const MAX_HEADER_BYTES: usize = 2048;

/// Names the HTTP client owns: framing, connection and proxy headers. A
/// custom value would desynchronise or redirect the request (unverified:
/// settle with fixture `mgmt-hook-reserved-headers`).
const RESERVED: [&str; 9] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "te",
    "upgrade",
    "trailer",
    "expect",
    "keep-alive",
];

/// The prefix of the proxy headers, all reserved.
const RESERVED_PREFIX: &str = "proxy-";

/// The pattern of a name, as the command inputs' schema states it: the
/// bytes [`is_name_byte`] admits, at least one.
pub(crate) const NAME_PATTERN: &str = "^[A-Za-z0-9-]+$";

/// Whether `byte` may appear in a custom header's name.
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

/// A hook's custom headers: names `[A-Za-z0-9-]+`, none reserved, none
/// twice (ignoring case); values valid HTTP header text; at most
/// [`MAX_HEADER_BYTES`] in all. Values are marked sensitive, so `Debug`
/// (here and in any `HeaderMap`) hides them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomHeaders(Vec<CustomHeader>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct CustomHeader {
    name: HeaderName,
    value: HeaderValue,
}

/// Why a set of custom headers is refused.
#[derive(Debug, thiserror::Error)]
pub enum HeaderError {
    /// A name that is no HTTP header name (the empty one included).
    #[error("webhook header name {name:?} is not an HTTP header name")]
    Name {
        /// The name as sent.
        name: String,
        /// Why `http` refused it.
        #[source]
        source: InvalidHeaderName,
    },
    /// An HTTP header name with a character outside `[A-Za-z0-9-]`.
    #[error("webhook header name {0:?} may only contain letters, digits and `-`")]
    NameCharacters(String),
    /// A name the HTTP client owns (`host`, `content-length`, `proxy-*`, …).
    #[error("webhook header {0:?} is set by the delivery itself and cannot be custom")]
    Reserved(String),
    /// A name sent twice, ignoring case.
    #[error("webhook header {0:?} is sent more than once")]
    Duplicate(String),
    /// A value that is not valid HTTP header text.
    #[error("webhook header {name:?} has a value that is not valid HTTP header text")]
    Value {
        /// The header's name as sent.
        name: String,
        /// Why `http` refused it.
        #[source]
        source: InvalidHeaderValue,
    },
    /// Names and values longer than [`MAX_HEADER_BYTES`] together.
    #[error("webhook headers take {0} bytes; at most {MAX_HEADER_BYTES} are allowed")]
    TooLarge(usize),
}

impl CustomHeaders {
    /// Adds every header to `headers`, replacing one of the same name.
    pub(crate) fn apply_to(&self, headers: &mut HeaderMap) {
        for header in &self.0 {
            headers.insert(header.name.clone(), header.value.clone());
        }
    }
}

impl CustomHeaders {
    /// The headers of `(name, value)` entries, refused as a write refuses
    /// them; borrows the values, so opened ones are never copied outside
    /// a zeroizing buffer. `O(n²)` duplicate check over at most a few dozen
    /// names (2 kB).
    pub(crate) fn from_entries<'a>(
        entries: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) -> Result<Self, HeaderError> {
        let bytes: usize = entries
            .clone()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        if bytes > MAX_HEADER_BYTES {
            return Err(HeaderError::TooLarge(bytes));
        }
        let mut headers: Vec<CustomHeader> = Vec::new();
        for (name, value) in entries {
            let header = CustomHeader::new(name, value)?;
            if headers.iter().any(|seen| seen.name == header.name) {
                return Err(HeaderError::Duplicate(name.to_owned()));
            }
            headers.push(header);
        }
        Ok(Self(headers))
    }
}

impl TryFrom<&HookHeaders> for CustomHeaders {
    type Error = HeaderError;

    fn try_from(sent: &HookHeaders) -> Result<Self, Self::Error> {
        Self::from_entries(
            sent.0
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
    }
}

impl CustomHeader {
    fn new(sent: &str, value: &str) -> Result<Self, HeaderError> {
        let name = HeaderName::from_bytes(sent.as_bytes()).map_err(|source| HeaderError::Name {
            name: sent.to_owned(),
            source,
        })?;
        if !sent.bytes().all(is_name_byte) {
            return Err(HeaderError::NameCharacters(sent.to_owned()));
        }
        if RESERVED.contains(&name.as_str()) || name.as_str().starts_with(RESERVED_PREFIX) {
            return Err(HeaderError::Reserved(sent.to_owned()));
        }
        let mut value = sensitive_value(value).map_err(|source| HeaderError::Value {
            name: sent.to_owned(),
            source,
        })?;
        value.set_sensitive(true);
        Ok(Self { name, value })
    }
}

/// `text` as a header value over a zeroizing copy, checked by `http` in
/// place (`from_maybe_shared` takes [`Bytes`] without copying).
fn sensitive_value(text: &str) -> Result<HeaderValue, InvalidHeaderValue> {
    let owned = Zeroizing::new(text.as_bytes().to_vec());
    HeaderValue::from_maybe_shared(Bytes::from_owner(owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every request shares the one zeroizing buffer of a value: building
    /// a request copies no secret.
    #[test]
    fn requests_share_a_values_buffer_and_never_print_it() {
        let sent = HookHeaders(vec![("Authorization".into(), "Bearer t0ken".into())]);
        let headers = CustomHeaders::try_from(&sent).unwrap();
        let (mut first, mut second) = (HeaderMap::new(), HeaderMap::new());
        headers.apply_to(&mut first);
        headers.apply_to(&mut second);
        let (one, two) = (&first["authorization"], &second["authorization"]);
        assert_eq!(one.as_bytes(), b"Bearer t0ken");
        assert_eq!(one.as_bytes().as_ptr(), two.as_bytes().as_ptr());
        assert!(one.is_sensitive());
        let shown = format!("{headers:?} {first:?}");
        assert!(!shown.contains("t0ken"), "{shown}");
    }
}
