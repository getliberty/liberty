//! [`ServePolicy`]: one typed object that turns "this representation, this
//! request" into a [`Delivery`] with every header an asset response carries.
//!
//! Built once per server (the cache-control and CSP values are computed
//! then) and used for every request; `deliver` is O(request headers) with
//! no allocation beyond the header map.

use std::time::{Duration, SystemTime};

use headers::{
    AcceptRanges, CacheControl, ContentLength, ContentRange, ETag, HeaderMapExt, LastModified,
};
use http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, VARY,
    X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderMap, HeaderValue};
use liberty_image::encode::{OutputFormat, SourceFormat};
use liberty_store::AssetAccess;

use super::conditional::Conditional;
use super::disposition::Naming;
use super::headers::{Media, ResponseHeaders, ServeHeaderError};
use super::range::{RangeDecision, decide};
use crate::blob::ByteRange;

/// `Cache-Control: max-age` of a public asset: one year. URLs hold the
/// content hash, so a changed asset has a new URL.
const PUBLIC_MAX_AGE: Duration = Duration::from_hours(365 * 24);

/// Sent on every asset response: no script, no plugin, no network, no
/// framing, whatever the bytes are (Review Focus 3).
const SANDBOX_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:";

/// Whether the response depends on the request's `Accept` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Negotiation {
    /// The same bytes for every `Accept`.
    Fixed,
    /// `auto=format` chose the format by `Accept`: the response says `Vary: Accept`.
    ByAccept,
}

/// Where the `Content-Type` comes from. Images always use the format the
/// bytes were sniffed or encoded as; only a file may use its stored type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentSource<'a> {
    /// An image served as stored: the format its bytes were sniffed as at
    /// upload (the client's declared type is never used).
    Image(SourceFormat),
    /// A transform's output format.
    Output(OutputFormat),
    /// A file: the type stored with it. A value that is not a valid media
    /// type is served as `application/octet-stream`.
    Declared(&'a str),
}

/// What is being served.
#[derive(Debug, Clone)]
pub struct Representation<'a> {
    /// The `Content-Type`'s source.
    pub content: ContentSource<'a>,
    /// The validator ([`original_etag`](super::original_etag) or
    /// [`derived_etag`](super::derived_etag)).
    pub etag: ETag,
    /// `Last-Modified`, when the asset has one.
    pub last_modified: Option<SystemTime>,
    /// The body's length in bytes.
    pub len: u64,
    /// Whether `Accept` chose the format.
    pub negotiation: Negotiation,
    /// The names `dl`, the vanity segment and the document supply.
    pub naming: Naming<'a>,
}

/// The validators of a representation: what the conditional headers are
/// evaluated against, known before its body is.
#[derive(Debug, Clone, Copy)]
pub struct Validators<'a> {
    /// The `ETag`.
    pub etag: &'a ETag,
    /// `Last-Modified`, when the asset has one.
    pub last_modified: Option<SystemTime>,
    /// Whether `Accept` chose the format.
    pub negotiation: Negotiation,
}

impl<'a> Representation<'a> {
    /// This representation's validators.
    pub fn validators(&'a self) -> Validators<'a> {
        Validators {
            etag: &self.etag,
            last_modified: self.last_modified,
            negotiation: self.negotiation,
        }
    }
}

/// An answer decided from the validators alone ([`ServePolicy::revalidate`]).
#[derive(Debug)]
pub enum Revalidated {
    /// 304: the client's copy is current.
    NotModified(ResponseHeaders),
    /// 412: `If-Match` or `If-Unmodified-Since` failed.
    PreconditionFailed(ResponseHeaders),
}

/// What to send for one request.
#[derive(Debug)]
pub enum Delivery {
    /// 200: the whole body.
    Full(ResponseHeaders),
    /// 206: only `range` of the body.
    Partial {
        /// Headers, with `Content-Range` and the partial `Content-Length`.
        headers: ResponseHeaders,
        /// The bytes to read.
        range: ByteRange,
    },
    /// 304 or 412, decided from the validators alone; no body.
    Revalidated(Revalidated),
    /// 416: the range lies outside the body.
    RangeNotSatisfiable {
        /// The representation's length.
        len: u64,
        /// Headers, with `Content-Range: bytes */<len>`.
        headers: ResponseHeaders,
    },
}

/// The headers every asset response shares, computed once.
#[derive(Debug, Clone)]
pub struct ServePolicy {
    cache_control: CacheControl,
    csp: HeaderValue,
}

impl ServePolicy {
    /// The policy for a dataset's asset access mode: a public asset may be
    /// kept by shared caches for a year (the reference's behaviour); a
    /// private one only by the requester's cache, and only after
    /// revalidating.
    pub fn new(access: AssetAccess) -> Self {
        let cache_control = match access {
            AssetAccess::Public => CacheControl::new()
                .with_public()
                .with_max_age(PUBLIC_MAX_AGE)
                .with_immutable(),
            AssetAccess::Private => CacheControl::new().with_private().with_no_cache(),
        };
        Self {
            cache_control,
            csp: HeaderValue::from_static(SANDBOX_CSP),
        }
    }

    /// The answer to a request that needs no body, decided from the
    /// validators alone (so a transform is not rendered for it): 412 when
    /// a precondition fails, else 304 when the client's copy is current
    /// (RFC 9110 §13.2.2 order); `None` when the body is sent.
    pub fn revalidate(
        &self,
        conditional: &Conditional,
        validators: Validators<'_>,
    ) -> Option<Revalidated> {
        if conditional.precondition_fails(validators.etag, validators.last_modified) {
            // Like a 416, a 412 depends on the request's headers: no cache
            // may keep it.
            let mut map = self.safety_headers();
            map.typed_insert(CacheControl::new().with_no_store());
            return Some(Revalidated::PreconditionFailed(ResponseHeaders::new(map)));
        }
        conditional
            .is_not_modified(validators.etag, validators.last_modified)
            .then(|| Revalidated::NotModified(self.validators(validators)))
    }

    /// Decides the status and headers of `rep` for a request with these
    /// conditionals and `Range`: [`Self::revalidate`], then `Range` unless
    /// `If-Range` fails.
    ///
    /// # Errors
    ///
    /// [`ServeHeaderError`] when a header value cannot be built.
    pub fn deliver(
        &self,
        conditional: &Conditional,
        range: Option<&headers::Range>,
        rep: &Representation<'_>,
    ) -> Result<Delivery, ServeHeaderError> {
        if let Some(answer) = self.revalidate(conditional, rep.validators()) {
            return Ok(Delivery::Revalidated(answer));
        }
        let decision = range
            .filter(|_| conditional.range_applies(&rep.etag, rep.last_modified))
            .map_or(RangeDecision::Full, |range| decide(range, rep.len));
        match decision {
            RangeDecision::Full => {
                let mut map = self.representation(rep)?;
                map.typed_insert(ContentLength(rep.len));
                Ok(Delivery::Full(ResponseHeaders::new(map)))
            }
            RangeDecision::Partial(bytes) => {
                let mut map = self.representation(rep)?;
                map.typed_insert(ContentLength(bytes.end() - bytes.start()));
                let content_range = ContentRange::bytes(bytes.start()..bytes.end(), rep.len)
                    .map_err(|error| ServeHeaderError::ContentRange {
                        start: bytes.start(),
                        end: bytes.end(),
                        len: rep.len,
                        source: Box::new(error),
                    })?;
                map.typed_insert(content_range);
                Ok(Delivery::Partial {
                    headers: ResponseHeaders::new(map),
                    range: bytes,
                })
            }
            RangeDecision::Unsatisfiable => {
                // A 416 depends on the request's `Range`, so no cache may keep
                // it: it carries no validators and says `no-store`.
                let mut map = self.safety_headers();
                map.typed_insert(CacheControl::new().with_no_store());
                map.typed_insert(ContentRange::unsatisfied_bytes(rep.len));
                Ok(Delivery::RangeNotSatisfiable {
                    len: rep.len,
                    headers: ResponseHeaders::new(map),
                })
            }
        }
    }

    /// The headers of a 304 (RFC 9110 §15.4.5): the validators and
    /// everything that governs caching, but no body headers.
    fn validators(&self, validators: Validators<'_>) -> ResponseHeaders {
        let mut map = HeaderMap::with_capacity(8);
        map.typed_insert(validators.etag.clone());
        if let Some(modified) = validators.last_modified {
            map.typed_insert(LastModified::from(modified));
        }
        map.typed_insert(self.cache_control.clone());
        if validators.negotiation == Negotiation::ByAccept {
            map.insert(VARY, HeaderValue::from_static("accept"));
        }
        map.extend(self.safety_headers());
        ResponseHeaders::new(map)
    }

    /// `nosniff`, the CSP and `Access-Control-Allow-Origin: *`: on every
    /// response, whatever the content. Any page may read an asset, as on
    /// the hosted CDN (fixture pending: H2 `cdn-cors`); the wildcard
    /// never carries credentials, so a private asset's bytes reach only a
    /// page that holds its own token.
    fn safety_headers(&self) -> HeaderMap {
        let mut map = HeaderMap::with_capacity(4);
        map.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        map.insert(CONTENT_SECURITY_POLICY, self.csp.clone());
        map.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        map
    }

    /// The headers of a 200 or 206, but for `Content-Length`/`Content-Range`.
    fn representation(&self, rep: &Representation<'_>) -> Result<HeaderMap, ServeHeaderError> {
        let mut map = self.validators(rep.validators()).into_map();
        let media = Media::of(rep.content);
        map.typed_insert(media.content_type);
        map.typed_insert(AcceptRanges::bytes());
        if let Some(disposition) = rep.naming.render(!media.inline_safe)? {
            map.insert(CONTENT_DISPOSITION, disposition);
        }
        Ok(map)
    }
}
