//! The persistent transform cache (L2): derivatives in the blob store under
//! `derived/<source sha256>/<cache key>`, written in the background.
//!
//! Shared by every instance (instances stay stateless); the GC deletes a
//! source's derivatives with it, by prefix. Writes run after the response
//! on at most `pending` background tasks: a full queue skips the write
//! (counted), it never makes a request wait for the cache.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use super::TransformKey;
use crate::blob::{BlobError, BlobStore};

/// Outcomes of background writes, counted (relaxed atomics: counters,
/// not synchronisation).
#[derive(Debug, Default)]
pub(super) struct WriteCounts {
    pub(super) written: AtomicU64,
    pub(super) failed: AtomicU64,
    pub(super) skipped: AtomicU64,
}

/// The end of one background write, on every path: dropped when the task
/// returns, panics or is dropped with its runtime, it counts a write that
/// ended uncounted as failed, gives the permit back and wakes
/// [`DerivedCache::settle`].
struct WriteEnd {
    permit: Option<OwnedSemaphorePermit>,
    ended: Arc<Notify>,
    counts: Arc<WriteCounts>,
    /// The write returned and its outcome was counted.
    counted: bool,
}

impl Drop for WriteEnd {
    fn drop(&mut self) {
        if !self.counted {
            self.counts.failed.fetch_add(1, Ordering::Relaxed);
            tracing::error!("derived cache write panicked or was dropped unfinished");
        }
        self.permit = None;
        self.ended.notify_waiters();
    }
}

/// L2 over a [`BlobStore`].
#[derive(Debug)]
pub(super) struct DerivedCache<B> {
    blobs: Arc<B>,
    /// Largest encoded output cached in and read back from L2.
    max_bytes: u64,
    /// One permit per background write in flight.
    pending: Arc<Semaphore>,
    /// The permits `pending` started with.
    capacity: NonZeroUsize,
    /// Woken whenever a background write ends.
    ended: Arc<Notify>,
    counts: Arc<WriteCounts>,
}

impl<B: BlobStore> DerivedCache<B> {
    /// L2 in `blobs`, with at most `pending` background writes at once and
    /// at most `max_bytes` per stored or read derivative.
    pub(super) fn new(blobs: Arc<B>, pending: NonZeroUsize, max_bytes: u64) -> Self {
        Self {
            blobs,
            max_bytes,
            pending: Arc::new(Semaphore::new(pending.get())),
            capacity: pending,
            ended: Arc::default(),
            counts: Arc::default(),
        }
    }

    /// The stored output (at most `max_bytes`), `None` when there is none.
    /// One object-store read; every failure but "not found" propagates,
    /// including [`BlobError::ReadTooLarge`] for an oversized derivative.
    pub(super) async fn get(&self, key: &TransformKey) -> Result<Option<Bytes>, BlobError> {
        let blob_key = key.blob_key();
        match self.blobs.get(&blob_key, None).await {
            Ok(body) => match body.into_bytes_bounded(self.max_bytes).await {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error @ BlobError::ReadTooLarge { limit }) => {
                    tracing::warn!(
                        key = blob_key.as_str(),
                        limit,
                        "derived cache read refused: stored derivative exceeds byte limit"
                    );
                    Err(error)
                }
                Err(error) => Err(error),
            },
            Err(BlobError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Stores `bytes` under `key` in the background, or skips it (counted)
    /// when `bytes` exceeds `max_bytes` or `pending` writes are already in
    /// flight. Needs a tokio runtime.
    pub(super) fn write_behind(&self, key: TransformKey, bytes: Bytes) {
        if bytes.len() as u64 > self.max_bytes {
            self.counts.skipped.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                source = %key.source(),
                bytes = bytes.len(),
                limit = self.max_bytes,
                "derived cache write skipped: output exceeds derived byte limit"
            );
            return;
        }
        let Ok(permit) = Arc::clone(&self.pending).try_acquire_owned() else {
            // The queue is full: the cache is an accelerator, so the
            // output (already served and in L1) simply is not persisted.
            self.counts.skipped.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(source = %key.source(), "derived cache write skipped: queue full");
            return;
        };
        let blobs = Arc::clone(&self.blobs);
        let end = WriteEnd {
            permit: Some(permit),
            ended: Arc::clone(&self.ended),
            counts: Arc::clone(&self.counts),
            counted: false,
        };
        tokio::spawn(async move {
            let mut end = end;
            let blob_key = key.blob_key();
            match blobs.put(&blob_key, bytes).await {
                Ok(()) => {
                    end.counts.written.fetch_add(1, Ordering::Relaxed);
                }
                // Not propagated, by design: the response was already
                // served and the cache is an accelerator; a lost write
                // costs one re-render later. Counted and logged with its cause.
                Err(error) => {
                    end.counts.failed.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(key = blob_key.as_str(), %error, "derived cache write failed");
                }
            }
            end.counted = true;
        });
    }

    /// Waits until every background write started so far has finished
    /// (graceful shutdown, tests): until every permit is back.
    pub(super) async fn settle(&self) {
        loop {
            // Registered before the check, so a write that ends between the
            // check and the wait still wakes it.
            let ended = self.ended.notified();
            let mut ended = std::pin::pin!(ended);
            ended.as_mut().enable();
            if self.pending.available_permits() == self.capacity.get() {
                return;
            }
            ended.await;
        }
    }

    /// The write counters.
    pub(super) fn counts(&self) -> &WriteCounts {
        &self.counts
    }
}
