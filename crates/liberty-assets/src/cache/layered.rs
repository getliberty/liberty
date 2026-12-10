//! [`TransformCache`]: L1 in front of L2; an L2 write failure is counted and
//! logged, never fails the response.
//!
//! A lookup is O(1) expected: one L1 probe (a hash and a sharded read lock);
//! an L1 miss adds one L2 read, an L2 miss one render. Concurrent misses of
//! one key run one L2 read and at most one render (single flight): the
//! first miss loads, the rest wait for its value. The load runs on its own
//! task, so a caller that goes away (a closed connection) neither wastes
//! the render nor makes a waiter start it again.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use liberty_core::AssetLimits;

use super::derived::DerivedCache;
use super::memory::{MemoryCache, TransformKey};
use crate::blob::BlobStore;
use crate::compute::admission_slots;
use crate::error::AssetError;

/// Where a [`Cached`] output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheSource {
    /// L1, or another request's load of the same key that this one joined:
    /// no I/O, no render.
    Memory,
    /// L2 (one object-store read); now in L1 too.
    Derived,
    /// Rendered by this request; now in L1, and written to L2 in the
    /// background.
    Rendered,
}

/// A transformed output and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    /// The output bytes (shared with L1, never copied).
    pub bytes: Bytes,
    /// Which layer answered.
    pub source: CacheSource,
}

/// A snapshot of the cache's counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheCounters {
    /// Answers from L1 (or a joined load).
    pub memory_hits: u64,
    /// Answers from L2.
    pub derived_hits: u64,
    /// Renders run.
    pub renders: u64,
    /// Background L2 writes that succeeded.
    pub derived_writes: u64,
    /// Background L2 writes that failed (logged with their cause).
    pub derived_write_failures: u64,
    /// L2 writes skipped because the write queue was full or the output
    /// exceeded `AssetLimits::max_derived_bytes`.
    pub derived_writes_skipped: u64,
    /// Bytes L1 holds now (with per-entry overhead).
    pub memory_bytes: u64,
}

/// The layered transform cache over a [`BlobStore`].
#[derive(Debug)]
pub struct TransformCache<B> {
    memory: MemoryCache,
    derived: DerivedCache<B>,
    memory_hits: AtomicU64,
    derived_hits: AtomicU64,
    renders: AtomicU64,
}

impl<B: BlobStore> TransformCache<B> {
    /// A cache of `limits.l1_cache_bytes` in memory over L2 in `blobs`, on
    /// a machine with `cores` cores. At most one background L2 write per
    /// job the compute pool admits (its admission slots) is in flight:
    /// every render can be persisted, and no burst holds more outputs in
    /// memory than the pool produced.
    ///
    /// L1 weighs an output by its length: build its `Bytes` from an
    /// exact-size buffer (`Vec::into_boxed_slice`, or `shrink_to_fit`
    /// first), or the spare capacity is held but not counted.
    pub fn new(blobs: Arc<B>, limits: &AssetLimits, cores: NonZeroUsize) -> Self {
        Self {
            memory: MemoryCache::new(limits.l1_cache_bytes),
            derived: DerivedCache::new(
                blobs,
                admission_slots(limits, cores),
                limits.max_derived_bytes,
            ),
            memory_hits: AtomicU64::new(0),
            derived_hits: AtomicU64::new(0),
            renders: AtomicU64::new(0),
        }
    }

    /// The output under `key`: from L1, else from L2, else from `render`
    /// (run at most once across concurrent callers of the same key).
    ///
    /// A hit in L1 answers on the caller's task, without I/O. A miss is
    /// loaded on a spawned task that owns the cache, so it completes (and
    /// fills L1 and L2) even when the caller is cancelled. A render's error
    /// propagates to the loading caller and is not cached: each waiter then
    /// tries in turn (errors are not shared, see the M4 A8 decision). A
    /// panicking load is [`AssetError::Panicked`].
    pub async fn get_or_render<F, Fut>(
        self: &Arc<Self>,
        key: &TransformKey,
        render: F,
    ) -> Result<Cached, AssetError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Bytes, AssetError>> + Send + 'static,
    {
        if let Some(bytes) = self.memory.get(key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Cached {
                bytes,
                source: CacheSource::Memory,
            });
        }
        let cache = Arc::clone(self);
        let key = *key;
        tokio::spawn(async move { cache.load(&key, render).await })
            .await
            .map_err(AssetError::from_join)?
    }

    /// The miss path: waits for another load of `key`, or loads it from L2
    /// or `render` and fills L1 (and L2 in the background).
    async fn load<F, Fut>(&self, key: &TransformKey, render: F) -> Result<Cached, AssetError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Bytes, AssetError>>,
    {
        let guard = match self.memory.get_or_guard(key).await {
            Ok(bytes) => {
                self.memory_hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Cached {
                    bytes,
                    source: CacheSource::Memory,
                });
            }
            Err(guard) => guard,
        };
        let (bytes, source) = if let Some(bytes) = self.derived.get(key).await? {
            self.derived_hits.fetch_add(1, Ordering::Relaxed);
            (bytes, CacheSource::Derived)
        } else {
            let bytes = render().await?;
            self.renders.fetch_add(1, Ordering::Relaxed);
            self.derived.write_behind(*key, bytes.clone());
            (bytes, CacheSource::Rendered)
        };
        // `Err` only when the placeholder was removed meanwhile (nothing in
        // this crate removes entries): the value was still handed to every
        // waiter, so the response is unaffected.
        if guard.insert(bytes.clone()).is_err() {
            tracing::debug!(source = %key.source(), "transform not kept in memory cache");
        }
        Ok(Cached { bytes, source })
    }

    /// Waits until every background L2 write started so far has finished.
    pub async fn settle(&self) {
        self.derived.settle().await;
    }

    /// The counters now.
    pub fn counters(&self) -> CacheCounters {
        let writes = self.derived.counts();
        CacheCounters {
            memory_hits: self.memory_hits.load(Ordering::Relaxed),
            derived_hits: self.derived_hits.load(Ordering::Relaxed),
            renders: self.renders.load(Ordering::Relaxed),
            derived_writes: writes.written.load(Ordering::Relaxed),
            derived_write_failures: writes.failed.load(Ordering::Relaxed),
            derived_writes_skipped: writes.skipped.load(Ordering::Relaxed),
            memory_bytes: self.memory.weight(),
        }
    }
}
