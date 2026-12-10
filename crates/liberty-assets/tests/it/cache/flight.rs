//! Single flight: concurrent misses of one key run one render, a
//! cancelled loader still fills the cache, failures are not cached.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use liberty_assets::{AssetError, CacheSource};

use super::{cache_of, key, rendered};
use crate::fakes::FakeBlobs;

#[tokio::test]
async fn concurrent_identical_misses_run_one_transform() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    let renders = Arc::new(AtomicU64::new(0));
    let tasks: Vec<_> = (0..100)
        .map(|_| {
            let cache = Arc::clone(&cache);
            let renders = Arc::clone(&renders);
            tokio::spawn(async move {
                cache
                    .get_or_render(&key(3, 4), || async move {
                        renders.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok(Bytes::from_static(b"one"))
                    })
                    .await
                    .unwrap()
            })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().bytes, Bytes::from_static(b"one"));
    }
    assert_eq!(renders.load(Ordering::SeqCst), 1);
    assert_eq!(cache.counters().renders, 1);
}

#[tokio::test]
async fn a_failed_render_is_not_cached() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    let failed = cache
        .get_or_render(&key(11, 1), || async { Err(AssetError::Busy) })
        .await;
    assert!(matches!(failed, Err(AssetError::Busy)));
    let retried = cache
        .get_or_render(&key(11, 1), || rendered(b"ok"))
        .await
        .unwrap();
    assert_eq!(retried.source, CacheSource::Rendered);
}

#[tokio::test]
async fn a_panicking_render_is_a_typed_error() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    let panicked = cache
        .get_or_render(&key(13, 1), || async {
            std::panic::panic_any::<&str>("encoder bug")
        })
        .await;
    match panicked {
        Err(AssetError::Panicked { message }) => assert_eq!(message, "encoder bug"),
        other => panic!("expected Panicked, got {other:?}"),
    }
    let retried = cache
        .get_or_render(&key(13, 1), || rendered(b"ok"))
        .await
        .unwrap();
    assert_eq!(retried.source, CacheSource::Rendered);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_loader_still_fills_the_cache_with_one_render() {
    let blobs = Arc::new(FakeBlobs::memory().await);
    let cache = cache_of(&blobs, 1 << 20);
    let renders = Arc::new(AtomicU64::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let first = {
        let (cache, renders) = (Arc::clone(&cache), Arc::clone(&renders));
        tokio::spawn(async move {
            cache
                .get_or_render(&key(14, 1), || async move {
                    renders.fetch_add(1, Ordering::SeqCst);
                    started_tx.send(()).unwrap();
                    release_rx.await.unwrap();
                    Ok(Bytes::from_static(b"kept"))
                })
                .await
        })
    };
    started_rx.await.unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    release_tx.send(()).unwrap();
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        cache.get_or_render(&key(14, 1), || async {
            panic!("the cancelled load must finish")
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(next.source, CacheSource::Memory);
    assert_eq!(next.bytes, Bytes::from_static(b"kept"));
    assert_eq!(renders.load(Ordering::SeqCst), 1);
}
