//! Counting the upload body while it streams, against the upload limits:
//! an image body is buffered under the process-wide upload memory
//! ([`UploadMemory`]); a file body streams to staging ([`file_body`]),
//! charged for the blob store's part buffers under the same memory.

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt as _;
use futures_util::stream::BoxStream;

use super::BodyStream;
use crate::blob::{BlobError, ContentDigests, ContentHasher};
use crate::compute::{ByteGate, BytePermit, Refused, counted_bytes};
use crate::error::AssetError;

/// `upload_memory_bytes`: what all buffered upload bodies may hold at
/// once. A body that would pass it is refused at once with
/// [`AssetError::Busy`] (503) instead of waiting: bodies hold their memory
/// while they wait for more of it, so waiting could deadlock.
#[derive(Debug)]
pub(super) struct UploadMemory {
    gate: ByteGate,
}

impl UploadMemory {
    /// Admit a single image up to the exact byte limit.
    pub(super) fn new(bytes: u64) -> Self {
        Self {
            gate: ByteGate::with_exclusive_remainder(bytes),
        }
    }

    /// What all bodies may hold, as the gate counts it.
    pub(super) fn capacity_bytes(&self) -> u64 {
        self.gate.capacity_bytes()
    }

    /// Grows `held` to `bytes` in all, never waiting.
    fn hold(&self, held: &mut Option<BytePermit>, bytes: u64) -> Result<(), Refused> {
        match held {
            Some(permit) => permit.try_grow(bytes)?,
            None => *held = Some(self.gate.try_acquire(bytes)?),
        }
        Ok(())
    }
}

/// The upload memory refused a file body's part buffers: carried through
/// the blob store as the body's error ([`BlobError::Body`]) and turned
/// back into [`AssetError::Busy`] by [`stored_body_error`].
#[derive(Debug, thiserror::Error)]
#[error("the upload memory refused a file body ({0:?})")]
struct MemoryRefused(Refused);

/// Full, never fits, or closed at shutdown: refused, not queued.
const fn busy(refused: Refused) -> AssetError {
    match refused {
        Refused::Full | Refused::OverCapacity | Refused::Closed => AssetError::Busy,
    }
}

/// The most upload memory a body of `size` bytes holds under `limit`
/// ([`buffer_image`]'s buffer, [`file_body`]'s charge): it grows to at
/// most twice the body and at most the limit, counted as the gate counts.
pub(super) const fn buffer_bytes(size: u64, limit: u64, capacity: u64) -> u64 {
    let buffer = size.saturating_mul(2);
    counted_bytes(if buffer < limit { buffer } else { limit }, capacity)
}

/// A buffered image body, holding its share of the upload memory until
/// it is dropped.
#[derive(Debug)]
pub(super) struct Buffered {
    pub(super) bytes: Bytes,
    pub(super) digests: ContentDigests,
    _memory: Option<BytePermit>,
}

/// Reads `body` whole, hashing it, refused with [`AssetError::TooLarge`]
/// the moment it passes `limit` and with [`AssetError::Busy`] when the
/// upload memory cannot hold its buffer (counted by capacity); a body that
/// fails to arrive is [`AssetError::BodyRead`]. O(n) time
/// (amortised: the buffer doubles); memory: the buffer, at most twice the
/// body and never above `limit`, plus the old buffer while it is copied.
pub(super) async fn buffer_image(
    mut body: BodyStream,
    limit: u64,
    memory: &UploadMemory,
) -> Result<Buffered, AssetError> {
    let mut hasher = ContentHasher::new(limit);
    let mut buffer = BytesMut::new();
    let mut held: Option<BytePermit> = None;
    // The buffer never grows past the cap (a cap beyond `usize` is none).
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to `usize::MAX` first"
    )]
    let cap = limit.min(usize::MAX as u64) as usize;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(AssetError::BodyRead)?;
        hasher
            .update(&chunk)
            .map_err(|too_large| AssetError::TooLarge {
                limit: too_large.limit,
            })?;
        let required = buffer.len() + chunk.len();
        if required > buffer.capacity() {
            // Grow as `Vec` would (at least double) but never past the
            // cap, and take the memory before allocating it.
            let capacity = required.max(buffer.capacity().saturating_mul(2)).min(cap);
            memory.hold(&mut held, capacity as u64).map_err(busy)?;
            // An exact allocation: `reserve` may round up past the
            // counted capacity.
            let mut grown = BytesMut::with_capacity(capacity);
            grown.extend_from_slice(&buffer);
            buffer = grown;
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(Buffered {
        bytes: buffer.freeze(),
        digests: hasher.finish(),
        _memory: held,
    })
}

/// A file body as the blob store reads it, holding upload memory for what
/// the store may buffer of it: what it has received, at most `bound` (the
/// store's `put_stream` buffer), grown by doubling like an image buffer
/// (O(log n) gate operations). The memory is given back when the store
/// drops the stream, after the bytes are staged. A read error is
/// [`BlobError::Body`]; so is a refusal of the memory ([`MemoryRefused`]),
/// never waiting for it. [`stored_body_error`] turns both back.
pub(super) fn file_body(
    body: BodyStream,
    memory: &UploadMemory,
    bound: u64,
) -> BoxStream<'_, Result<Bytes, BlobError>> {
    let mut held: Option<BytePermit> = None;
    let (mut holding, mut received) = (0_u64, 0_u64);
    body.map(move |chunk| {
        let chunk = chunk.map_err(BlobError::Body)?;
        received = received.saturating_add(chunk.len() as u64);
        if received > holding && holding < bound {
            let grown = received.max(holding.saturating_mul(2)).min(bound);
            memory.hold(&mut held, grown).map_err(|refused| {
                BlobError::Body(std::io::Error::other(MemoryRefused(refused)))
            })?;
            holding = grown;
        }
        Ok(chunk)
    })
    .boxed()
}

/// A failed write of a streamed upload body: a refused upload memory is
/// [`AssetError::Busy`], the body's own failure the client's
/// ([`AssetError::BodyRead`]), a body over its cap [`AssetError::TooLarge`],
/// anything else the blob store's.
pub(super) fn stored_body_error(error: BlobError) -> AssetError {
    match error {
        BlobError::Body(error) => match error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<MemoryRefused>())
        {
            Some(&MemoryRefused(refused)) => busy(refused),
            None => AssetError::BodyRead(error),
        },
        BlobError::TooLarge { limit } => AssetError::TooLarge { limit },
        other @ (BlobError::NotFound(_)
        | BlobError::Backend { .. }
        | BlobError::ReadTooLarge { .. }) => AssetError::Blob(other),
    }
}
