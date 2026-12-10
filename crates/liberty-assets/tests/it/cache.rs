//! The layered transform cache: L1 in memory, L2 in the blob store,
//! single flight on concurrent misses, failed L2 writes counted.

mod flight;

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use liberty_assets::{
    AssetError, BlobError, BlobPrefix, BlobStore as _, CacheSource, TransformCache, TransformKey,
};
use liberty_core::{AssetLimits, Limits, Sha256Hex};
use tokio::sync::Notify;

use crate::fakes::{Call, FakeBlobs};

fn digest(byte: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([byte; 32])
}

fn key(source: u8, output: u8) -> TransformKey {
    TransformKey::new(digest(source), digest(output))
}

fn cores() -> NonZeroUsize {
    NonZeroUsize::new(2).unwrap()
}

fn cache_of(blobs: &Arc<FakeBlobs>, l1_bytes: u64) -> Arc<TransformCache<FakeBlobs>> {
    let limits = AssetLimits {
        l1_cache_bytes: l1_bytes,
        ..Limits::DEFAULT.assets
    };
    Arc::new(TransformCache::new(Arc::clone(blobs), &limits, cores()))
}

fn rendered(bytes: &'static [u8]) -> std::future::Ready<Result<Bytes, AssetError>> {
    std::future::ready(Ok(Bytes::from_static(bytes)))
}

#[tokio::test]
async fn l1_hit_needs_no_blob_call() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    let first = cache
        .get_or_render(&key(1, 2), || rendered(b"webp"))
        .await
        .unwrap();
    assert_eq!(first.source, CacheSource::Rendered);
    cache.settle().await;
    let before = blobs.calls();
    let second = cache
        .get_or_render(&key(1, 2), || async { panic!("an L1 hit must not render") })
        .await
        .unwrap();
    assert_eq!(second.source, CacheSource::Memory);
    assert_eq!(second.bytes, first.bytes);
    assert_eq!(blobs.calls(), before, "an L1 hit touched the blob store");
}

#[tokio::test]
async fn l1_is_weighted_by_bytes_and_evicts() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let capacity = 64 << 10;
    let cache = cache_of(&blobs, capacity);
    let chunk = Bytes::from(vec![7; 20 << 10]);
    for output in 0..8 {
        let bytes = chunk.clone();
        cache
            .get_or_render(&key(1, output), || async { Ok(bytes) })
            .await
            .unwrap();
        assert!(
            cache.counters().memory_bytes <= capacity,
            "L1 grew past its byte budget"
        );
    }
    assert!(
        cache.counters().memory_bytes >= 20 << 10,
        "L1 keeps nothing"
    );
    cache.settle().await;
    let mut evicted = 0;
    for output in 0..8 {
        let again = cache
            .get_or_render(&key(1, output), || async {
                panic!("L2 holds every output")
            })
            .await
            .unwrap();
        if again.source == CacheSource::Derived {
            evicted += 1;
        }
    }
    assert!(
        evicted >= 4,
        "160 KiB of outputs in a 64 KiB cache evicted only {evicted}"
    );
}

#[tokio::test]
async fn l2_hit_fills_l1() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    blobs
        .put(&key(5, 6).blob_key(), Bytes::from_static(b"stored"))
        .await
        .unwrap();
    let cache = cache_of(&blobs, 1 << 20);
    let first = cache
        .get_or_render(&key(5, 6), || async { panic!("an L2 hit must not render") })
        .await
        .unwrap();
    assert_eq!(first.source, CacheSource::Derived);
    assert_eq!(first.bytes, Bytes::from_static(b"stored"));
    let calls = blobs.calls();
    let second = cache
        .get_or_render(&key(5, 6), || async { panic!("an L1 hit must not render") })
        .await
        .unwrap();
    assert_eq!(second.source, CacheSource::Memory);
    assert_eq!(blobs.calls(), calls);
}

#[tokio::test]
async fn l2_write_failure_is_counted_and_response_still_served() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    blobs.fail(Call::Put);
    let cache = cache_of(&blobs, 1 << 20);
    let served = cache
        .get_or_render(&key(7, 8), || rendered(b"avif"))
        .await
        .unwrap();
    assert_eq!(served.bytes, Bytes::from_static(b"avif"));
    cache.settle().await;
    let counters = cache.counters();
    assert_eq!(counters.derived_write_failures, 1);
    assert_eq!(counters.derived_writes, 0);
}

#[tokio::test]
async fn a_panicking_l2_write_wakes_settle_and_is_counted() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let release = Arc::new(Notify::new());
    blobs.faults().put_panics_after = Some(Arc::clone(&release));
    let cache = cache_of(&blobs, 1 << 20);
    cache
        .get_or_render(&key(7, 9), || rendered(b"png"))
        .await
        .unwrap();
    let settled = tokio::spawn({
        let cache = Arc::clone(&cache);
        async move { cache.settle().await }
    });
    // `settle` is waiting before the write panics.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!settled.is_finished(), "the write is still running");
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), settled)
        .await
        .expect("a panicked write wakes settle")
        .unwrap();
    assert_eq!(cache.counters().derived_write_failures, 1);
}

#[tokio::test]
async fn derived_keys_live_under_source_prefix() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    cache
        .get_or_render(&key(9, 1), || rendered(b"a"))
        .await
        .unwrap();
    cache
        .get_or_render(&key(9, 2), || rendered(b"b"))
        .await
        .unwrap();
    cache
        .get_or_render(&key(10, 1), || rendered(b"c"))
        .await
        .unwrap();
    cache.settle().await;
    assert_eq!(cache.counters().derived_writes, 3);
    let expected = format!("derived/{}/{}", digest(9), digest(1));
    assert_eq!(key(9, 1).blob_key().as_str(), expected);
    let removed = blobs
        .delete_prefix(&BlobPrefix::derived_of(&digest(9)))
        .await
        .unwrap();
    assert_eq!(removed, 2, "the prefix holds exactly that source's outputs");
    assert!(blobs.get(&key(10, 1).blob_key(), None).await.is_ok());
}

#[tokio::test]
async fn an_l2_read_error_propagates_and_is_not_a_miss() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    blobs.fail(Call::Get);
    let cache = cache_of(&blobs, 1 << 20);
    let failed = cache
        .get_or_render(&key(12, 1), || async {
            panic!("a failed L2 read must not render")
        })
        .await;
    assert!(
        matches!(failed, Err(AssetError::Blob(BlobError::Backend { .. }))),
        "{failed:?}"
    );
    assert_eq!(cache.counters().renders, 0);
}

#[tokio::test]
async fn render_at_max_derived_bytes_caches_and_reads_back_from_l2() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let max_bytes: usize = 4096;
    let limits = AssetLimits {
        l1_cache_bytes: 1 << 20,
        max_derived_bytes: max_bytes as u64,
        ..Limits::DEFAULT.assets
    };
    let writer = Arc::new(TransformCache::new(Arc::clone(&blobs), &limits, cores()));
    let exact = Bytes::from(vec![0xAB; max_bytes]);
    let served = writer
        .get_or_render(&key(20, 1), {
            let exact = exact.clone();
            move || async move { Ok(exact) }
        })
        .await
        .unwrap();
    assert_eq!(served.source, CacheSource::Rendered);
    assert_eq!(served.bytes, exact);
    writer.settle().await;
    assert_eq!(writer.counters().derived_writes, 1);

    // Cold L1 reads the exact-size derivative back from L2.
    let reader = Arc::new(TransformCache::new(Arc::clone(&blobs), &limits, cores()));
    let hit = reader
        .get_or_render(&key(20, 1), || async {
            panic!("exact-limit L2 hit must not re-render")
        })
        .await
        .unwrap();
    assert_eq!(hit.source, CacheSource::Derived);
    assert_eq!(hit.bytes, exact);

    // An output 1 byte over the limit is served but skipped from L2.
    let oversized = Bytes::from(vec![0xCD; max_bytes + 1]);
    let served_over = writer
        .get_or_render(&key(20, 2), {
            let oversized = oversized.clone();
            move || async move { Ok(oversized) }
        })
        .await
        .unwrap();
    assert_eq!(served_over.bytes, oversized);
    writer.settle().await;
    assert_eq!(writer.counters().derived_writes_skipped, 1);
    assert!(!blobs.exists(&key(20, 2).blob_key()).await);
}

#[tokio::test]
async fn replaced_oversized_derivative_in_l2_is_rejected_without_filling_l1() {
    let dir = tempfile::tempdir().unwrap();
    let max_bytes: usize = 1024;
    let limits = AssetLimits {
        l1_cache_bytes: 1 << 20,
        max_derived_bytes: max_bytes as u64,
        ..Limits::DEFAULT.assets
    };
    let target = key(21, 1);

    for (blobs, payload_len) in [
        (Arc::new(FakeBlobs::memory().await), max_bytes + 1),
        (Arc::new(FakeBlobs::file(dir.path()).await), 128 << 10),
    ] {
        // Replace the object in L2 with a derivative exceeding the limit.
        blobs
            .put(&target.blob_key(), Bytes::from(vec![0xEE; payload_len]))
            .await
            .unwrap();

        let cache = Arc::new(TransformCache::new(Arc::clone(&blobs), &limits, cores()));
        let failed = cache
            .get_or_render(&target, || async {
                panic!("oversized L2 object must fail as a typed error, not render")
            })
            .await;
        assert!(
            matches!(
                failed,
                Err(AssetError::Blob(BlobError::ReadTooLarge { limit })) if limit == max_bytes as u64
            ),
            "{failed:?}"
        );
        assert_eq!(cache.counters().renders, 0);
        assert_eq!(cache.counters().memory_bytes, 0);
    }
}
