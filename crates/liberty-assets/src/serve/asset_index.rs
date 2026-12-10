//! [`AssetIndex`]: the in-process asset index, `(dataset, asset id)` → the
//! asset's [`AssetLocation`], reused for `asset_index_ttl` so a warm CDN
//! request runs no SQL.
//!
//! Only found assets are remembered: an upload must be served the moment
//! its document commits (the Studio shows the preview at once), so a "not
//! found" is never cached. A found asset whose document is deleted, or
//! whose dataset turns its assets private, is served for at most one TTL
//! more (`Limits::DEFAULT.assets.asset_index_ttl`).
//!
//! `quick_cache` weighed by bytes (`asset_index_bytes`; S3-FIFO, sharded
//! locks): a hit is O(1) expected and allocates nothing (the lookup borrows
//! the scope and asset id, [`Probe`]); a miss is one
//! [`AssetLocator::locate`] (one SQL statement over the store). Concurrent
//! misses of one asset each look it up (no single flight: a lookup is one
//! indexed statement, and a found asset is then a hit for everyone).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use liberty_core::{AssetId, DatasetScope};
use quick_cache::sync::Cache;
use quick_cache::{Equivalent, Weighter};
use tokio::time::Instant;

use super::resolve::{AssetLocation, AssetLocator};
use crate::cache::items_hint;
use crate::error::AssetError;

/// A remembered location and when it stops being trusted.
#[derive(Debug, Clone)]
struct Entry {
    expires: Instant,
    location: Arc<AssetLocation>,
}

/// The index's key: the dataset and the asset id it names.
type Key = (DatasetScope, AssetId);

/// A borrowed [`Key`] for lookups: it hashes as the tuple does (each field
/// in order), so a hit clones nothing.
#[derive(Hash)]
struct Probe<'a>(&'a DatasetScope, &'a AssetId);

impl Equivalent<Key> for Probe<'_> {
    fn equivalent(&self, key: &Key) -> bool {
        *self.0 == key.0 && *self.1 == key.1
    }
}

/// A sizing hint for the cache's tables (not a budget): the typical weight
/// of an entry ([`EntryWeighter`]). `quick_cache` derives its shard count
/// from it; a wrong guess within an order of magnitude only changes
/// bookkeeping overhead.
const TYPICAL_ENTRY_BYTES: u64 = 512;

/// What every entry costs: its key and entry inline, and the shared
/// location behind the `Arc` (its own strings are weighed apart).
const ENTRY_OVERHEAD: u64 = (size_of::<(Key, Entry)>() + size_of::<AssetLocation>()) as u64;

/// Weighs an entry by the heap it holds: [`ENTRY_OVERHEAD`] plus its
/// strings (project, dataset, extension, the document's file name and
/// type). An image's header facts are inline in [`ENTRY_OVERHEAD`].
#[derive(Debug, Clone, Copy)]
struct EntryWeighter;

impl Weighter<Key, Entry> for EntryWeighter {
    fn weight(&self, (scope, asset): &Key, entry: &Entry) -> u64 {
        let stored = entry.location.asset.as_ref();
        let text = [
            Some(scope.project.as_str()),
            Some(scope.dataset.as_str()),
            Some(asset.extension.as_str()),
            stored.and_then(|asset| asset.original_filename.as_deref()),
            stored.and_then(|asset| asset.mime_type.as_deref()),
        ];
        let strings: usize = text.into_iter().flatten().map(str::len).sum();
        ENTRY_OVERHEAD + strings as u64
    }
}

/// The asset index over an [`AssetLocator`].
#[derive(Debug)]
pub(super) struct AssetIndex<L> {
    locator: L,
    entries: Cache<Key, Entry, EntryWeighter>,
    ttl: Duration,
    lookups: AtomicU64,
}

impl<L: AssetLocator> AssetIndex<L> {
    /// An index of at most `bytes` of assets (as [`EntryWeighter`] weighs
    /// them), each trusted for `ttl`.
    pub(super) fn new(locator: L, bytes: u64, ttl: Duration) -> Self {
        let items = items_hint(bytes, TYPICAL_ENTRY_BYTES);
        Self {
            locator,
            entries: Cache::with_weighter(items, bytes.max(1), EntryWeighter),
            ttl,
            lookups: AtomicU64::new(0),
        }
    }

    /// Where `asset` of `scope` is: remembered, or looked up now.
    pub(super) async fn locate(
        &self,
        scope: &DatasetScope,
        asset: &AssetId,
    ) -> Result<Option<Arc<AssetLocation>>, AssetError> {
        let now = Instant::now();
        let hit = self.entries.get(&Probe(scope, asset));
        if let Some(entry) = hit.filter(|entry| entry.expires > now) {
            return Ok(Some(entry.location));
        }
        self.lookups.fetch_add(1, Ordering::Relaxed);
        let Some(location) = self.locator.locate(scope, asset).await? else {
            return Ok(None);
        };
        let location = Arc::new(location);
        if location.asset.is_some() {
            let expires = now + self.ttl;
            self.entries.insert(
                (scope.clone(), asset.clone()),
                Entry {
                    expires,
                    location: Arc::clone(&location),
                },
            );
        }
        Ok(Some(location))
    }

    /// Lookups the locator ran (index misses) so far.
    pub(super) fn lookups(&self) -> u64 {
        self.lookups.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use liberty_core::{AssetId, DatasetScope, Sha1Hex, Sha256Hex};
    use liberty_store::AssetAccess;

    use super::AssetIndex;
    use crate::catalog::BlobFacts;
    use crate::error::AssetError;
    use crate::serve::{AssetLocation, AssetLocator, StoredAsset};

    const TTL: Duration = Duration::from_millis(750);
    const JUST_BEFORE: Duration = Duration::from_millis(749);

    /// A locator whose answer the test changes, counting its lookups.
    #[derive(Clone, Default)]
    struct Fake {
        found: Arc<Mutex<bool>>,
        calls: Arc<Mutex<u32>>,
    }

    impl AssetLocator for Fake {
        fn locate(
            &self,
            _scope: &DatasetScope,
            _asset: &AssetId,
        ) -> impl Future<Output = Result<Option<AssetLocation>, AssetError>> + Send {
            *self.calls.lock().unwrap() += 1;
            let asset = self.found.lock().unwrap().then(|| StoredAsset {
                blob: BlobFacts {
                    sha256: Sha256Hex::from_bytes([1; 32]),
                    sha1: Sha1Hex::from_bytes([1; 20]),
                    size: 4,
                    probe: None,
                },
                original_filename: None,
                mime_type: None,
            });
            std::future::ready(Ok(Some(AssetLocation {
                access: AssetAccess::Public,
                asset,
            })))
        }
    }

    fn target() -> (DatasetScope, AssetId) {
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        let asset = format!("file-{}-pdf", Sha1Hex::from_bytes([1; 20]))
            .parse()
            .unwrap();
        (scope, asset)
    }

    async fn found(index: &AssetIndex<Fake>) -> bool {
        let (scope, asset) = target();
        let location = index.locate(&scope, &asset).await.unwrap();
        location.unwrap().asset.is_some()
    }

    #[tokio::test(start_paused = true)]
    async fn a_found_asset_is_served_until_its_ttl_ends() {
        let fake = Fake::default();
        *fake.found.lock().unwrap() = true;
        let index = AssetIndex::new(fake.clone(), 1 << 20, TTL);
        assert!(found(&index).await);
        // The document is deleted: within the TTL the index still serves
        // the asset without asking the locator.
        *fake.found.lock().unwrap() = false;
        tokio::time::advance(JUST_BEFORE).await;
        assert!(found(&index).await);
        assert_eq!(*fake.calls.lock().unwrap(), 1);
        // Past the TTL it asks again and sees the deletion.
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(!found(&index).await);
        assert_eq!(*fake.calls.lock().unwrap(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_asset_is_never_remembered() {
        let fake = Fake::default();
        let index = AssetIndex::new(fake.clone(), 1 << 20, TTL);
        assert!(!found(&index).await);
        // Uploaded a moment later: served at once.
        *fake.found.lock().unwrap() = true;
        assert!(found(&index).await);
        assert_eq!(index.lookups(), 2);
    }
}
