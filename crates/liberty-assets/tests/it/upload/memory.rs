//! The upload memory: what buffered image bodies and streaming file
//! bodies hold together (`upload_memory_bytes` covers every upload), the
//! growth of one buffer, and the startup check against the image cap.

use std::num::NonZeroUsize;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::stream;
use futures_util::{FutureExt as _, StreamExt as _};
use liberty_assets::{
    AssetError, BlobStore, BodyStream, ComputePool, ObjectStoreBlobs, PublicCdnUrl, UploadService,
};
use liberty_core::{AssetLimits, UploadMemoryBelowImageCap};
use liberty_wire::UploadParams;
use tokio::sync::watch;

use super::harness::{CDN, Harness, dataset, file, image, uploader};
use super::limits::{limits, within_5s};
use super::png::noisy;
use crate::fakes::{FakeBlobs, FakeCatalog};

/// `bytes` in one chunk, then held open until `release` turns true;
/// `polled` turns true once the first chunk was taken.
fn held(bytes: Vec<u8>, polled: watch::Sender<bool>, release: watch::Receiver<bool>) -> BodyStream {
    let rest = async move {
        polled.send_replace(true);
        let mut release = release;
        release.wait_for(|go| *go).await.unwrap();
        None::<std::io::Result<Bytes>>
    };
    stream::iter([Ok(Bytes::from(bytes))])
        .chain(stream::once(rest).filter_map(std::future::ready))
        .boxed()
}

#[tokio::test]
async fn upload_memory_semaphore_bounds_concurrent_images() {
    // ~30 KiB per image, 100 KiB for all: three fit, the fourth is shed.
    let h = Harness::with_limits(limits(AssetLimits {
        upload_memory_bytes: 100 << 10,
        max_image_upload_bytes: 32 << 10,
        ..AssetLimits::DEFAULT
    }))
    .await;
    let bytes = noisy(100, 100);
    assert!(
        (29 << 10..30 << 10).contains(&bytes.len()),
        "{}",
        bytes.len()
    );
    let (release_tx, release) = watch::channel(false);
    let mut uploads = Vec::new();
    for n in 0..3 {
        let (polled_tx, mut polled) = watch::channel(false);
        let body = held(bytes.clone(), polled_tx, release.clone());
        let service = std::sync::Arc::clone(&h.service);
        let ds = dataset("p1", &format!("ds{n}"));
        uploads.push(tokio::spawn(async move {
            let request = image(UploadParams::default());
            service.upload(&ds, request, body, &uploader()).await
        }));
        within_5s(polled.wait_for(|on| *on)).await.unwrap();
    }
    let ds = dataset("p1", "ds3");
    let fourth = h
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await;
    assert!(matches!(fourth, Err(AssetError::Busy)), "{fourth:?}");

    release_tx.send_replace(true);
    for upload in uploads {
        within_5s(upload).await.unwrap().unwrap();
    }
    h.upload(&ds, image(UploadParams::default()), bytes)
        .await
        .unwrap();
}

#[tokio::test]
async fn image_buffer_never_grows_past_the_upload_cap() {
    // Cap and memory 31 KiB, a ~30 KiB image in 1 KiB chunks: doubling
    // past 16 KiB would ask for 32 KiB; clamped to the cap, it fits.
    let h = Harness::with_limits(limits(AssetLimits {
        upload_memory_bytes: 31 << 10,
        max_image_upload_bytes: 31 << 10,
        ..AssetLimits::DEFAULT
    }))
    .await;
    let bytes = noisy(100, 100);
    let chunks: Vec<_> = bytes
        .chunks(1 << 10)
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect();
    let body = stream::iter(chunks).boxed();
    let ds = dataset("p1", "production");
    let who = uploader();
    let request = image(UploadParams::default());
    h.service.upload(&ds, request, body, &who).await.unwrap();
}

#[tokio::test]
async fn upload_memory_below_the_image_cap_is_refused_at_startup() {
    let assets = AssetLimits {
        upload_memory_bytes: 1 << 20,
        max_image_upload_bytes: 2 << 20,
        ..AssetLimits::DEFAULT
    };
    let error = startup_error(&assets).await;
    assert_eq!(
        error,
        UploadMemoryBelowImageCap {
            upload_memory_bytes: 1 << 20,
            max_image_upload_bytes: 2 << 20,
        }
    );
}

#[tokio::test]
async fn non_kib_caps_admit_one_full_image_and_cancellation_returns_the_permit() {
    for side in [1, 20, 100] {
        let bytes = noisy(side, side);
        let cap = bytes.len() as u64;
        let h = Harness::with_limits(limits(AssetLimits {
            upload_memory_bytes: cap,
            max_image_upload_bytes: cap,
            ..AssetLimits::DEFAULT
        }))
        .await;
        let ds = dataset("p1", "production");
        let request = || image(UploadParams::default());
        let who = uploader();
        {
            let (polled_tx, polled) = watch::channel(false);
            let (_release_tx, release) = watch::channel(false);
            let body = held(bytes.clone(), polled_tx, release);
            let mut first = std::pin::pin!(h.service.upload(&ds, request(), body, &who));
            assert!(first.as_mut().now_or_never().is_none(), "cap {cap}");
            assert!(*polled.borrow());
            let next = h.upload(&ds, request(), noisy(1, 1)).await;
            assert!(matches!(next, Err(AssetError::Busy)), "{next:?}");
        }
        let capacity = h.service.capacity();
        assert_eq!(capacity.memory_bytes, cap);
        assert_eq!(capacity.image_bytes(cap), cap);
        h.upload(&ds, request(), bytes).await.unwrap();
    }
}

#[tokio::test]
async fn the_image_cap_must_fit_the_effective_gate_even_for_clamped_limits() {
    let error = startup_error(&AssetLimits {
        upload_memory_bytes: u64::MAX,
        max_image_upload_bytes: u64::MAX,
        ..AssetLimits::DEFAULT
    })
    .await;
    assert_eq!(error.max_image_upload_bytes, u64::MAX);
    assert!(error.upload_memory_bytes < error.max_image_upload_bytes);
}

async fn startup_error(assets: &AssetLimits) -> UploadMemoryBelowImageCap {
    let catalog = FakeCatalog::default();
    let refused = UploadService::new(
        FakeBlobs::memory().await,
        catalog.clone(),
        catalog.documents(),
        Arc::new(ComputePool::new(&limits(*assets), NonZeroUsize::MIN).unwrap()),
        PublicCdnUrl::new(CDN).unwrap(),
        limits(*assets),
    );
    refused.err().expect("refused")
}

// File bodies: what a file has received, at most the store's
// `put_stream` buffer, given back once its bytes are staged.

const KIB: usize = 1 << 10;

fn small_budget() -> AssetLimits {
    AssetLimits {
        upload_memory_bytes: 64 << 10,
        max_image_upload_bytes: 32 << 10,
        ..AssetLimits::DEFAULT
    }
}

#[tokio::test]
async fn a_streaming_file_holds_upload_memory_until_its_bytes_are_staged() {
    let h = Harness::with_limits(limits(small_budget())).await;
    let ds = dataset("p1", "production");
    let who = uploader();
    let request = || file("application/octet-stream", UploadParams::default());
    let (polled_tx, polled) = watch::channel(false);
    let (release_tx, release) = watch::channel(false);
    let body = held(vec![b'a'; 40 * KIB], polled_tx, release);
    let mut first = std::pin::pin!(h.service.upload(&ds, request(), body, &who));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(*polled.borrow(), "the first chunk was taken");

    // 40 KiB of 64 are held: another 40 KiB file, or an image needing
    // more than what is left, is refused as busy instead of passing the
    // budget.
    let second = h.upload(&ds, request(), vec![b'b'; 40 * KIB]).await;
    assert!(matches!(second, Err(AssetError::Busy)), "{second:?}");
    let image_bytes = noisy(100, 100);
    assert!(image_bytes.len() > 24 * KIB, "{}", image_bytes.len());
    let refused = h
        .upload(&ds, image(UploadParams::default()), image_bytes.clone())
        .await;
    assert!(matches!(refused, Err(AssetError::Busy)), "{refused:?}");

    release_tx.send_replace(true);
    first.await.unwrap();
    h.upload(&ds, request(), vec![b'b'; 40 * KIB])
        .await
        .unwrap();
    h.upload(&ds, image(UploadParams::default()), image_bytes)
        .await
        .unwrap();
}

#[tokio::test]
async fn capacity_reports_what_one_file_body_may_hold() {
    let h = Harness::new().await;
    let capacity = h.service.capacity();
    let bound = <ObjectStoreBlobs as BlobStore>::PUT_STREAM_BUFFER_BYTES;
    assert_eq!(bound, 20 << 20, "(2 parts in flight + 2) × 5 MiB");
    assert_eq!(capacity.max_file_buffer_bytes, bound);
    assert_eq!(capacity.file_bytes(KIB as u64), 2 * KIB as u64);
    assert_eq!(capacity.file_bytes(2 << 30), bound);
}

#[tokio::test]
async fn an_upload_memory_below_one_file_buffer_lets_a_large_file_stream_alone() {
    // 64 KiB of upload memory, far below the store's 20 MiB buffer: a
    // 100 KiB file is charged the whole memory, not refused forever.
    let h = Harness::with_limits(limits(small_budget())).await;
    let capacity = h.service.capacity();
    assert_eq!(capacity.max_file_buffer_bytes, capacity.memory_bytes);
    let ds = dataset("p1", "production");
    let request = file("application/octet-stream", UploadParams::default());
    h.upload(&ds, request, vec![b'c'; 100 * KIB]).await.unwrap();
}
