//! [`BlobStore`]: the port for blob bytes by content key, and what it
//! returns. Writes are idempotent (same key, same bytes), so no
//! conditional put is needed for correctness; every write is atomic and
//! durable (a reader sees the whole object or none: S3
//! `PUT`/`CompleteMultipartUpload`; on the filesystem a synced temp file
//! renamed into place).

use std::future::Future;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt as _};
use liberty_core::Sha256Hex;

use super::{BackendKind, BlobError, BlobKey, BlobPrefix};

/// A non-empty byte range of a blob: `start..end` (end exclusive). Serving
/// resolves a client's `Range` against the blob's known length first, so a
/// range always lies inside the blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    start: u64,
    end: u64,
}

impl ByteRange {
    /// `start..end`, or `None` when it is empty or reversed.
    pub const fn new(start: u64, end: u64) -> Option<Self> {
        if start < end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// First byte.
    pub const fn start(self) -> u64 {
        self.start
    }

    /// One past the last byte.
    pub const fn end(self) -> u64 {
        self.end
    }
}

/// The bytes of a blob, whole or streamed.
pub enum BlobBody {
    /// Held in memory (small blobs, cache hits): served without a copy.
    Bytes(Bytes),
    /// Streamed from the store.
    Stream(BoxStream<'static, Result<Bytes, BlobError>>),
}

impl BlobBody {
    /// The whole body in one buffer: O(n) copies for a stream, none for
    /// [`BlobBody::Bytes`]. A stream's error ends the read.
    pub async fn into_bytes(self) -> Result<Bytes, BlobError> {
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            Self::Stream(stream) => collect_stream(stream, None).await,
        }
    }

    /// Collect at most `max_bytes`. Rejects any chunk that would pass the
    /// cap before the collector sees or copies it, without pre-allocating
    /// `max_bytes`. O(n) time; no copy for [`BlobBody::Bytes`] or a single
    /// chunk.
    pub async fn into_bytes_bounded(self, max_bytes: u64) -> Result<Bytes, BlobError> {
        let too_large = move || BlobError::ReadTooLarge { limit: max_bytes };
        match self {
            Self::Bytes(bytes) if bytes.len() as u64 > max_bytes => Err(too_large()),
            Self::Bytes(bytes) => Ok(bytes),
            Self::Stream(stream) => {
                collect_stream(bounded_stream(stream, max_bytes, too_large), None).await
            }
        }
    }

    /// Collect exactly the admitted bytes. Reject overflow before the collector
    /// sees that chunk, and truncation before decode. O(n) time, one output
    /// buffer sized for the source, or no copy for a single chunk.
    pub(crate) async fn into_exact_bytes(self, expected: u64) -> Result<Bytes, BlobError> {
        let mismatch = move || BlobError::Backend {
            kind: BackendKind::Other,
            source: format!("expected {expected} bytes from the blob store").into(),
        };
        let bytes = match self {
            Self::Bytes(bytes) => bytes,
            Self::Stream(stream) => {
                if expected > isize::MAX as u64 {
                    return Err(mismatch());
                }
                collect_stream(bounded_stream(stream, expected, mismatch), Some(expected)).await?
            }
        };
        if bytes.len() as u64 != expected {
            return Err(mismatch());
        }
        Ok(bytes)
    }
}

/// Wraps `stream` so any chunk that would push the collected bytes past
/// `limit` returns `on_overflow()` before the collector sees or copies it.
fn bounded_stream(
    stream: BoxStream<'static, Result<Bytes, BlobError>>,
    limit: u64,
    on_overflow: impl Fn() -> BlobError + Send + 'static,
) -> impl Stream<Item = Result<Bytes, BlobError>> + Send + Unpin {
    let mut left = limit;
    stream.map(move |chunk| {
        let bytes = chunk?;
        left = left
            .checked_sub(bytes.len() as u64)
            .ok_or_else(&on_overflow)?;
        Ok(bytes)
    })
}

/// The collector probes for a second chunk even after an empty stream.
/// A blob backend only promises a Stream and may reject polls after EOF.
async fn collect_stream(
    stream: impl Stream<Item = Result<Bytes, BlobError>> + Send + Unpin,
    size_hint: Option<u64>,
) -> Result<Bytes, BlobError> {
    object_store::collect_bytes(stream.fuse(), size_hint).await
}

impl std::fmt::Debug for BlobBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => f.debug_tuple("Bytes").field(&bytes.len()).finish(),
            Self::Stream(_) => f.write_str("Stream"),
        }
    }
}

/// How [`BlobStore::put_stream`] wrote a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// The body fit in one part: one plain write.
    OnePut {
        /// The bytes stored.
        bytes: u64,
    },
    /// The body was larger than one part: a multipart upload.
    Multipart {
        /// The bytes stored.
        bytes: u64,
        /// How many parts.
        parts: u64,
    },
}

/// A staging object older than the age asked for: an upload that never
/// finished (its process died between staging and promotion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleStaging {
    /// Its key, under `blobs/.staging/`.
    pub key: BlobKey,
    /// When the store last wrote it.
    pub last_modified: SystemTime,
}

/// One page of derivative sources ([`BlobStore::derived_sources`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedSources {
    /// The distinct sources of the objects listed, in key order.
    pub sources: Vec<Sha256Hex>,
    /// Where the next page starts when the listing may go on; `None` only
    /// once the listing ended.
    pub next: Option<DerivedCursor>,
}

/// Where a listing of `derived/` resumes: the last location a page
/// listed (opaque; only the store that answered it reads it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedCursor(pub(super) String);

/// Bytes by content key (`blobs/<sha256>`, `derived/<sha256>/<cache key>`,
/// `blobs/.staging/<uuid>`).
pub trait BlobStore: Send + Sync + 'static {
    /// The most bytes one [`put_stream`](Self::put_stream) holds in memory
    /// at once, whatever the body's size or chunking (the body's current
    /// chunk aside): what the upload memory charges a file body for.
    const PUT_STREAM_BUFFER_BYTES: u64;

    /// Stores `bytes` under `key`.
    fn put(
        &self,
        key: &BlobKey,
        bytes: Bytes,
    ) -> impl Future<Output = Result<(), BlobError>> + Send;

    /// Stores a streamed body under `key`: one write when it fits in one
    /// part, a multipart upload otherwise, with memory bounded by a few
    /// parts whatever the body's size. When the body yields an error, or
    /// the future is dropped, nothing is stored (a started multipart upload
    /// is aborted) and the body's error is returned.
    fn put_stream(
        &self,
        key: &BlobKey,
        body: BoxStream<'_, Result<Bytes, BlobError>>,
    ) -> impl Future<Output = Result<Stored, BlobError>> + Send;

    /// The bytes under `key`, or `range` of them; a missing key is
    /// [`BlobError::NotFound`].
    fn get(
        &self,
        key: &BlobKey,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<BlobBody, BlobError>> + Send;

    /// Copies `from` to `to` inside the store (staging → final key).
    fn copy(
        &self,
        from: &BlobKey,
        to: &BlobKey,
    ) -> impl Future<Output = Result<(), BlobError>> + Send;

    /// Whether an object is stored under `key` (one metadata request).
    fn contains(&self, key: &BlobKey) -> impl Future<Output = Result<bool, BlobError>> + Send;

    /// The sources of the next page of `derived/` after `after` (from the
    /// start when `None`), in key order on every backend, so pages from
    /// `None` until `next` is `None` reach every source; a source whose
    /// derivatives span two pages is in both. A page is at most `limit`
    /// objects (S3, in-memory: O(limit)) or `limit` source directories
    /// (filesystem: one sorted `readdir` of `derived/`, O(sources)).
    /// Objects under `derived/` that are not ours are skipped (logged) but
    /// still move the cursor on.
    fn derived_sources(
        &self,
        after: Option<&DerivedCursor>,
        limit: usize,
    ) -> impl Future<Output = Result<DerivedSources, BlobError>> + Send;

    /// Deletes `key`. Deleting a missing key succeeds (S3 cannot tell the
    /// two apart, so no adapter does).
    fn delete(&self, key: &BlobKey) -> impl Future<Output = Result<(), BlobError>> + Send;

    /// Deletes every key under `prefix`; returns how many.
    fn delete_prefix(
        &self,
        prefix: &BlobPrefix,
    ) -> impl Future<Output = Result<u64, BlobError>> + Send;

    /// At most `limit` staging objects last written more than `age` ago:
    /// what the GC deletes (with [`BlobStore::delete`]) after
    /// `staging_max_age`. The age is the store's `LastModified` (its
    /// clock) compared with this host's clock. An upload in flight is safe
    /// only while `staging_max_age` exceeds the longest upload plus twice
    /// `gc_delete_deadline` plus the clock skew between store and host:
    /// age alone does not make an upload younger (the limits are validated
    /// in `liberty_core`; the GC passes an
    /// [`liberty_core::StagingMaxAge`]). O(staging objects) per call. An
    /// unfinished S3 multipart upload is not an object (the bucket's
    /// `AbortIncompleteMultipartUpload` rule removes it).
    fn staging_older_than(
        &self,
        age: Duration,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<StaleStaging>, BlobError>> + Send;
}

/// Deletes a blob and its derivatives: what the catalog calls during
/// garbage collection, with no lock or transaction held and under the GC
/// delete deadline (object-safe, so the catalog port need not be generic
/// over the store). Its client's request timeout must not exceed that
/// deadline.
pub trait BlobDeleter: Send + Sync {
    /// Deletes the blob `sha256` and everything derived from it.
    fn delete_blob<'a>(&'a self, sha256: &'a Sha256Hex) -> BoxFuture<'a, Result<(), BlobError>>;
}

/// Every store deletes a blob the same way: its derivatives first, then the
/// original, so a failure leaves the original (and the catalog row) for the
/// next sweep rather than derivatives without a source.
impl<B: BlobStore> BlobDeleter for B {
    fn delete_blob<'a>(&'a self, sha256: &'a Sha256Hex) -> BoxFuture<'a, Result<(), BlobError>> {
        Box::pin(async move {
            self.delete_prefix(&BlobPrefix::derived_of(sha256)).await?;
            self.delete(&BlobKey::blob(sha256)).await
        })
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use futures_util::{StreamExt as _, stream};

    use super::{BackendKind, BlobBody, BlobError};

    // Unlike stream::empty, unfold panics if polled after returning None.
    fn empty_body() -> BlobBody {
        BlobBody::Stream(stream::unfold((), |()| async { None }).boxed())
    }

    #[tokio::test]
    async fn empty_stream_stops_at_eof() {
        assert!(empty_body().into_bytes().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn exact_read_checks_empty_stream_length_at_eof() {
        assert!(matches!(
            empty_body().into_exact_bytes(1).await,
            Err(BlobError::Backend {
                kind: BackendKind::Other,
                ..
            })
        ));
        assert!(empty_body().into_exact_bytes(0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn exact_read_reuses_single_chunks_and_checks_resident_bytes() {
        let bytes = Bytes::from_static(b"single");
        let body = BlobBody::Stream(stream::iter([Ok(bytes.clone())]).boxed());
        let read = body.into_exact_bytes(6).await.unwrap();
        assert_eq!(read.as_ptr(), bytes.as_ptr());
        assert!(BlobBody::Bytes(bytes).into_exact_bytes(5).await.is_err());
    }

    #[tokio::test]
    async fn exact_read_stops_at_the_first_excess_chunk_and_preserves_errors() {
        let part = Bytes::from_static(b"ab");
        for (size, accepted) in [(3, false), (4, true), (5, false)] {
            let chunks = stream::iter([Ok(part.clone()), Ok(part.clone())]);
            let body = BlobBody::Stream(chunks.boxed());
            let result = body.into_exact_bytes(size).await;
            if accepted {
                assert_eq!(result.unwrap(), &b"abab"[..]);
            } else {
                assert!(matches!(
                    result,
                    Err(BlobError::Backend {
                        kind: BackendKind::Other,
                        ..
                    })
                ));
            }
        }
        for size in [1, 2] {
            let chunks = stream::iter([
                Ok(part.clone()),
                Err(BlobError::Body(std::io::Error::other("transport"))),
            ]);
            let body = BlobBody::Stream(chunks.boxed());
            let result = body.into_exact_bytes(size).await;
            if size == 1 {
                assert!(matches!(result, Err(BlobError::Backend { .. })));
            } else {
                assert!(matches!(result, Err(BlobError::Body(_))));
            }
        }
    }

    #[tokio::test]
    async fn bounded_read_accepts_up_to_limit_and_rejects_excess_before_polling_further() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        assert!(empty_body().into_bytes_bounded(0).await.unwrap().is_empty());

        let single = Bytes::from_static(b"abcd");
        let body = BlobBody::Stream(stream::iter([Ok(single.clone())]).boxed());
        let read = body.into_bytes_bounded(4).await.unwrap();
        assert_eq!(read.as_ptr(), single.as_ptr());

        assert_eq!(
            BlobBody::Bytes(single.clone())
                .into_bytes_bounded(4)
                .await
                .unwrap(),
            single
        );
        assert!(matches!(
            BlobBody::Bytes(single).into_bytes_bounded(3).await,
            Err(BlobError::ReadTooLarge { limit: 3 })
        ));

        let pulled = Arc::new(AtomicUsize::new(0));
        let pulled_in_stream = Arc::clone(&pulled);
        let chunks = stream::unfold(0_usize, move |step| {
            let pulled = Arc::clone(&pulled_in_stream);
            async move {
                pulled.fetch_add(1, Ordering::SeqCst);
                match step {
                    0 => Some((Ok(Bytes::from_static(b"aa")), 1)),
                    1 => Some((Ok(Bytes::from_static(b"bbb")), 2)),
                    _ => panic!("stream must not be polled past the first excess chunk"),
                }
            }
        });
        let err = BlobBody::Stream(chunks.boxed())
            .into_bytes_bounded(4)
            .await
            .unwrap_err();
        assert!(
            matches!(err, BlobError::ReadTooLarge { limit: 4 }),
            "{err:?}"
        );
        assert_eq!(pulled.load(Ordering::SeqCst), 2);
    }
}
