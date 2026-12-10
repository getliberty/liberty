//! The in-process transform cache (L1): `quick_cache`, weighed by bytes
//! (`l1_cache_bytes`), single-flight on concurrent misses.
//!
//! S3-FIFO eviction (scan-resistant: a burst of one-off thumbnails does not
//! flush the hot set), sharded locks, no background threads. Lookup and
//! insert are O(1) expected; eviction is amortised O(1) per insert.

use bytes::Bytes;
use liberty_core::Sha256Hex;
use quick_cache::sync::{Cache, DefaultLifecycle, PlaceholderGuard};
use quick_cache::{DefaultHashBuilder, Weighter};

use crate::blob::BlobKey;

/// One transformed output: the source blob and the image engine's cache
/// key of the prepared request (`liberty_image::exec::Prepared::cache_key`).
/// The same pair names the L1 entry and the L2 object
/// (`derived/<source>/<output>`), so deleting a source's derivatives by
/// prefix removes exactly what this key can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransformKey {
    source: Sha256Hex,
    output: Sha256Hex,
}

impl TransformKey {
    /// The output `output` of the blob `source`.
    pub const fn new(source: Sha256Hex, output: Sha256Hex) -> Self {
        Self { source, output }
    }

    /// The source blob's SHA-256.
    pub const fn source(&self) -> &Sha256Hex {
        &self.source
    }

    /// The prepared request's cache key.
    pub const fn output(&self) -> &Sha256Hex {
        &self.output
    }

    /// Where L2 keeps this output: `derived/<source>/<output>`.
    pub fn blob_key(&self) -> BlobKey {
        BlobKey::derived(&self.source, &self.output)
    }
}

/// A sizing hint for the cache's tables (not a budget): the typical size of
/// a transformed image (a Studio thumbnail or preview in WebP). `quick_cache`
/// derives its shard count and ghost-queue size from it; a wrong guess
/// within an order of magnitude only changes bookkeeping overhead.
const TYPICAL_OUTPUT_BYTES: u64 = 64 << 10;

/// What an entry costs besides its bytes: its key and the `Bytes` handle,
/// so an empty output still weighs something and the weight tracks heap use.
const ENTRY_OVERHEAD: u64 = size_of::<(TransformKey, Bytes)>() as u64;

/// Weighs an entry by its bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct ByteWeighter;

impl Weighter<TransformKey, Bytes> for ByteWeighter {
    fn weight(&self, _key: &TransformKey, bytes: &Bytes) -> u64 {
        bytes.len() as u64 + ENTRY_OVERHEAD
    }
}

type Inner = Cache<TransformKey, Bytes, ByteWeighter>;

/// The guard of a miss: while it lives, every other lookup of the same key
/// waits; inserting wakes them with the value, dropping it (an error, a
/// cancelled request) hands the load to the next waiter.
pub(super) type MissGuard<'a> = PlaceholderGuard<
    'a,
    TransformKey,
    Bytes,
    ByteWeighter,
    DefaultHashBuilder,
    DefaultLifecycle<TransformKey, Bytes>,
>;

/// L1: transformed outputs in memory, at most `capacity` bytes (with
/// [`ENTRY_OVERHEAD`] each). `quick_cache` splits the capacity over its
/// shards; an output heavier than one shard's share is handed to waiters
/// but not kept (it is served from L2 next time).
pub(super) struct MemoryCache {
    inner: Inner,
}

impl MemoryCache {
    /// A cache of at most `capacity` bytes.
    pub(super) fn new(capacity: u64) -> Self {
        let estimated_items = items_hint(capacity, TYPICAL_OUTPUT_BYTES);
        Self {
            inner: Cache::with(
                estimated_items,
                capacity,
                ByteWeighter,
                DefaultHashBuilder::default(),
                DefaultLifecycle::default(),
            ),
        }
    }

    /// The cached bytes, without waiting for a load in flight.
    pub(super) fn get(&self, key: &TransformKey) -> Option<Bytes> {
        self.inner.get(key)
    }

    /// The cached bytes, or the guard that makes this caller the one
    /// loader of `key` (single flight). Waits while another caller loads it.
    pub(super) async fn get_or_guard(&self, key: &TransformKey) -> Result<Bytes, MissGuard<'_>> {
        self.inner.get_value_or_guard_async(key).await
    }

    /// The bytes held now, with their overhead.
    pub(super) fn weight(&self) -> u64 {
        self.inner.weight()
    }
}

/// How many entries of `typical` bytes fit in `capacity`: the items hint
/// of a byte-weighed `quick_cache`, at least 1 and at most `u32::MAX` (a
/// hint; any larger table is waste). `typical` is not zero.
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to `u32::MAX` first, so the cast is exact"
)]
pub(crate) const fn items_hint(capacity: u64, typical: u64) -> usize {
    let items = capacity / typical;
    let items = if items == 0 {
        1
    } else if items > u32::MAX as u64 {
        u32::MAX
    } else {
        items as u32
    };
    items as usize
}

impl std::fmt::Debug for MemoryCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryCache")
            .field("entries", &self.inner.len())
            .field("weight", &self.inner.weight())
            .field("capacity", &self.inner.capacity())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::items_hint;

    #[test]
    fn the_items_hint_is_clamped_to_one_and_u32_max() {
        assert_eq!(items_hint(0, 512), 1);
        assert_eq!(items_hint(1024, 512), 2);
        assert_eq!(items_hint(u64::MAX, 1), u32::MAX as usize);
    }
}
