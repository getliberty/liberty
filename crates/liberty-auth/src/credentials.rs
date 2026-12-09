//! What a request presents, and the one parser of the `Authorization`
//! header into it ([`Credentials::from_headers`]), shared by every HTTP
//! front (`liberty-api`, `liberty-mcp`). Human review: auth.

use http::HeaderMap;
use http::header::AUTHORIZATION;

use crate::secret::SecretDigest;

/// The credentials of a request.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    /// No `Authorization` header.
    Anonymous,
    /// `Authorization: Bearer <token>`.
    Bearer(String),
}
// No variant for a malformed header: `from_headers` refuses it with
// `MalformedAuthorization` before any authenticator runs, so none can turn
// it into an anonymous request.

/// The `Authorization` header is not exactly one `Bearer <token>` value:
/// another scheme, an empty token, a token with bytes other than visible
/// ASCII, or a second `Authorization` header. Each front answers it its own
/// way (the API with 400, MCP with 401), never as an anonymous request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the Authorization header must be one `Bearer <token>` value, the token visible ASCII; send it once, or leave it out to call anonymously"
)]
pub struct MalformedAuthorization;

impl Credentials {
    /// Hash a presented bearer before constructing a lookup future.
    /// O(bearer length) time and O(1) space per port call.
    pub(crate) fn digest(&self) -> Option<SecretDigest> {
        match self {
            Self::Anonymous => None,
            Self::Bearer(token) => Some(SecretDigest::of(token)),
        }
    }

    /// The credentials `headers` present: [`Credentials::Anonymous`]
    /// without an `Authorization` header, else `Bearer <token>` (scheme
    /// case-insensitive, RFC 9110 §11.1; the token visible ASCII, spaces
    /// around it ignored).
    ///
    /// # Errors
    /// [`MalformedAuthorization`] for any other value, and for a second
    /// `Authorization` header: the field is one value (RFC 9110 §11.6.2),
    /// and reading only the first would let a proxy in front authorize one
    /// credential while the server acts on the other (security: human
    /// review).
    pub fn from_headers(headers: &HeaderMap) -> Result<Self, MalformedAuthorization> {
        let mut values = headers.get_all(AUTHORIZATION).iter();
        let Some(value) = values.next() else {
            return Ok(Self::Anonymous);
        };
        if values.next().is_some() {
            return Err(MalformedAuthorization);
        }
        let bytes = value.as_bytes();
        let (scheme, token) = bytes
            .iter()
            .position(|&b| b == b' ')
            .map(|space| (&bytes[..space], bytes[space + 1..].trim_ascii()))
            .ok_or(MalformedAuthorization)?;
        if !scheme.eq_ignore_ascii_case(b"bearer")
            || token.is_empty()
            || !token.iter().all(u8::is_ascii_graphic)
        {
            return Err(MalformedAuthorization);
        }
        // Visible ASCII only (checked above), so the conversion is exact.
        Ok(Self::Bearer(String::from_utf8_lossy(token).into_owned()))
    }
}

/// Never prints the token.
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Anonymous => f.write_str("Anonymous"),
            Self::Bearer(_) => liberty_core::fmt_redacted("Bearer", f),
        }
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn with(value: &[u8]) -> Result<Credentials, MalformedAuthorization> {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_bytes(value).unwrap());
        Credentials::from_headers(&headers)
    }

    /// A log shows whether a token was presented, never the token.
    #[test]
    fn debug_never_shows_the_token() {
        let shown = format!("{:?}", Credentials::Bearer("secret-token".into()));
        assert_eq!(shown, "Bearer(<redacted>)");
        assert_eq!(format!("{:?}", Credentials::Anonymous), "Anonymous");
    }

    #[test]
    fn parses_bearer_tokens_and_refuses_the_rest() {
        let bearer = |token: &str| Ok(Credentials::Bearer(token.into()));
        assert_eq!(
            Credentials::from_headers(&HeaderMap::new()),
            Ok(Credentials::Anonymous)
        );
        assert_eq!(with(b"Bearer abc"), bearer("abc"));
        assert_eq!(with(b"bearer abc"), bearer("abc"));
        assert_eq!(with(b"BEARER abc"), bearer("abc"));
        assert_eq!(with(b"Bearer  abc "), bearer("abc"));
        for bad in [
            &b"Bearer"[..],
            b"Bearer ",
            b"Basic abc",
            b"abc",
            b"Bearer a b",
            b"Bearer a\tb",
            b"Bearer \xff",
            b"Bearer ab\x80c",
        ] {
            assert_eq!(with(bad), Err(MalformedAuthorization), "{bad:?}");
        }
    }

    #[test]
    fn a_second_authorization_header_is_refused() {
        for second in ["Bearer abc", "Bearer other", "Basic abc"] {
            let mut headers = HeaderMap::new();
            headers.append(AUTHORIZATION, HeaderValue::from_static("Bearer abc"));
            headers.append(AUTHORIZATION, HeaderValue::from_static(second));
            assert_eq!(
                Credentials::from_headers(&headers),
                Err(MalformedAuthorization),
                "{second}"
            );
        }
    }
}
