//! [`ResponseHeaders`]: the headers of an asset response (content type,
//! cache control, `ETag`, `nosniff`, the sandbox CSP, disposition), built
//! by [`ServePolicy`](super::ServePolicy), and which content types are
//! served inline and which as `attachment`. `http` types only, no axum.

use headers::{ContentType, ETag, Header};
use http::header::InvalidHeaderValue;
use http::{HeaderMap, HeaderValue};
use liberty_core::{Sha1Hex, Sha256Hex};
use mime::Mime;

use super::ContentSource;

/// How many hex digits of a transform cache key an `ETag` carries (128
/// bits: unique per cached output, shorter than the 256-bit key).
const DERIVED_ETAG_HEX: usize = 32;

/// The headers an asset response carries. Built only by this crate's
/// header functions, so every response carries the safety headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResponseHeaders(HeaderMap);

impl ResponseHeaders {
    /// The headers, to copy onto a response.
    pub const fn as_map(&self) -> &HeaderMap {
        &self.0
    }

    /// The headers, by value.
    pub fn into_map(self) -> HeaderMap {
        self.0
    }

    /// Wraps a map [`ServePolicy`](super::ServePolicy) has filled.
    pub(super) const fn new(map: HeaderMap) -> Self {
        Self(map)
    }
}

/// Why a response header could not be built. Every variant is a bug in the
/// caller's input or in this module; none comes from a client request.
#[derive(Debug, thiserror::Error)]
pub enum ServeHeaderError {
    /// `Content-Disposition` held bytes a header cannot carry.
    #[error("Content-Disposition is not a valid header value: {0}")]
    Disposition(#[from] InvalidHeaderValue),
    /// A byte range resolved against a body's length does not fit that
    /// body (a bug in serving, never the client's input).
    #[error("bytes {start}..{end} do not fit the {len}-byte body they were resolved against")]
    RangeOutsideBody {
        /// First byte.
        start: u64,
        /// One past the last byte.
        end: u64,
        /// The body's length.
        len: u64,
    },
    /// `Content-Range` was asked for an empty or reversed range.
    #[error("Content-Range for bytes {start}..{end} of {len} is not valid")]
    ContentRange {
        /// First byte.
        start: u64,
        /// One past the last byte.
        end: u64,
        /// The representation's length.
        len: u64,
        /// What the `headers` crate objected to.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

/// The `ETag` of an original: the quoted SHA-1 of its bytes (`"<sha1>"`).
pub fn original_etag(sha1: &Sha1Hex) -> ETag {
    etag_of(&sha1.to_string())
}

/// The `ETag` of a transform: the quoted first 32 hex digits of its cache
/// key, which already covers the source hash, the plan and the renderer
/// version.
pub fn derived_etag(cache_key: &Sha256Hex) -> ETag {
    let hex = cache_key.to_string();
    etag_of(&hex[..DERIVED_ETAG_HEX])
}

/// `"<hex>"` as an entity tag. Only the two digest types above call it,
/// whose text is lowercase hex digits: always a valid `etagc` run (RFC 9110
/// §8.8.3), so the parse cannot fail (pinned by the serve header tests).
#[expect(
    clippy::expect_used,
    reason = "a quoted run of hex digits is a valid entity tag; only digest types reach here"
)]
fn etag_of(hex: &str) -> ETag {
    format!("\"{hex}\"")
        .parse()
        .expect("a quoted hex digest is a valid entity tag")
}

/// The wire form of a typed header (one value), without allocating.
pub(super) fn raw_value<H: Header>(header: &H) -> Option<HeaderValue> {
    /// Keeps the first value a header encodes.
    struct First(Option<HeaderValue>);
    impl Extend<HeaderValue> for First {
        fn extend<I: IntoIterator<Item = HeaderValue>>(&mut self, values: I) {
            if self.0.is_none() {
                self.0 = values.into_iter().next();
            }
        }
    }
    let mut first = First(None);
    header.encode(&mut first);
    first.0
}

/// A `Content-Type` and whether a browser may show that type inline.
pub(super) struct Media {
    pub(super) content_type: ContentType,
    pub(super) inline_safe: bool,
}

impl Media {
    pub(super) fn of(content: ContentSource<'_>) -> Self {
        let unknown = Self {
            content_type: ContentType::octet_stream(),
            inline_safe: false,
        };
        let declared = match content {
            ContentSource::Image(format) => format.content_type(),
            ContentSource::Output(format) => format.content_type(),
            ContentSource::Declared(declared) => declared,
        };
        // A stored type that is not a media type is unknown content: served
        // as opaque bytes and as an attachment, never guessed at.
        let Ok(mime) = declared.parse::<Mime>() else {
            return unknown;
        };
        let inline_safe = is_inline_safe(&mime);
        Self {
            content_type: ContentType::from(mime),
            inline_safe,
        }
    }
}

/// Types a browser shows without running anything of ours or the
/// uploader's: images (SVG included: the CSP sandbox forbids its scripts),
/// audio, video, PDF, plain text and JSON. Everything else (HTML, XHTML,
/// JavaScript, XML and unknown types) is an attachment.
fn is_inline_safe(mime: &Mime) -> bool {
    matches!(
        (mime.type_(), mime.subtype()),
        (mime::IMAGE | mime::AUDIO | mime::VIDEO, _)
            | (mime::APPLICATION, mime::PDF | mime::JSON)
            | (mime::TEXT, mime::PLAIN)
    )
}
