//! What the service takes and gives: [`ServeRequest`] in, [`ServeOutcome`]
//! out, and the step that turns a [`Delivery`] into an outcome, reading
//! the body only for a 200 or a 206.

use bytes::Bytes;
use http::HeaderValue;
use liberty_auth::Identity;

use crate::blob::{BlobBody, ByteRange};
use crate::cache::CacheCounters;
use crate::error::AssetError;
use crate::serve::{
    CdnQuery, CdnTarget, Conditional, Delivery, ResponseHeaders, Revalidated, ServeHeaderError,
};

/// One asset request, parsed by the API layer.
#[derive(Debug, Clone)]
pub struct ServeRequest {
    /// The path, parsed.
    pub target: CdnTarget,
    /// The query string (transform parameters, `dl`).
    pub query: CdnQuery,
    /// `Accept` (for `auto=format`).
    pub accept: Option<HeaderValue>,
    /// The conditional headers.
    pub conditional: Conditional,
    /// `Range`.
    pub range: Option<headers::Range>,
    /// Who asks, authenticated for the path's project (private assets).
    pub identity: Identity,
}

/// A response body with its headers.
#[derive(Debug)]
pub struct AssetResponse {
    /// The headers.
    pub headers: ResponseHeaders,
    /// The bytes.
    pub body: BlobBody,
}

/// What a request resolved to.
#[derive(Debug)]
pub enum ServeOutcome {
    /// 200: the whole body.
    Full(AssetResponse),
    /// 206: the requested range of it.
    Partial(AssetResponse),
    /// 304: the client's copy is current.
    NotModified(ResponseHeaders),
    /// 412: `If-Match` or `If-Unmodified-Since` failed.
    PreconditionFailed(ResponseHeaders),
    /// 416: the range lies outside the asset.
    RangeNotSatisfiable(ResponseHeaders),
}

impl From<Revalidated> for ServeOutcome {
    fn from(answer: Revalidated) -> Self {
        match answer {
            Revalidated::NotModified(headers) => Self::NotModified(headers),
            Revalidated::PreconditionFailed(headers) => Self::PreconditionFailed(headers),
        }
    }
}

/// What serving has done so far (for gates and diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServeCounters {
    /// Asset index misses: each ran one lookup (one SQL statement).
    pub lookups: u64,
    /// Reads of stored blobs (originals, files and render sources).
    pub blob_reads: u64,
    /// The transform cache's counters (its L2 reads are object-store calls).
    pub cache: CacheCounters,
}

/// `delivery` as an outcome; `body` reads the bytes of a 200 (`None`) or
/// a 206 (the range), and only then.
pub(super) async fn respond<F, Fut>(delivery: Delivery, body: F) -> Result<ServeOutcome, AssetError>
where
    F: FnOnce(Option<ByteRange>) -> Fut,
    Fut: Future<Output = Result<BlobBody, AssetError>>,
{
    Ok(match delivery {
        Delivery::Full(headers) => ServeOutcome::Full(AssetResponse {
            headers,
            body: body(None).await?,
        }),
        Delivery::Partial { headers, range } => ServeOutcome::Partial(AssetResponse {
            headers,
            body: body(Some(range)).await?,
        }),
        Delivery::Revalidated(answer) => answer.into(),
        Delivery::RangeNotSatisfiable { headers, .. } => ServeOutcome::RangeNotSatisfiable(headers),
    })
}

/// `range` of `bytes` (`None`: all of them), sharing them. The policy
/// resolved `range` against `bytes.len()`, so it fits; a range that does
/// not is a bug here, reported rather than clamped.
pub(super) fn slice(bytes: Bytes, range: Option<ByteRange>) -> Result<Bytes, ServeHeaderError> {
    let Some(range) = range else {
        return Ok(bytes);
    };
    // An end past `usize::MAX` is past the body too: one error for both.
    let index = |at: u64| usize::try_from(at).ok().filter(|&at| at <= bytes.len());
    match (index(range.start()), index(range.end())) {
        (Some(start), Some(end)) => Ok(bytes.slice(start..end)),
        _ => Err(ServeHeaderError::RangeOutsideBody {
            start: range.start(),
            end: range.end(),
            len: bytes.len() as u64,
        }),
    }
}
