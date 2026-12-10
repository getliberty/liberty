//! Uploads while garbage collection deletes their blob: the claim waits
//! for the deletion, and gives up with 503 after twice the delete deadline,
//! or, for an image holding its body under the upload memory, after the
//! request budget.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use liberty_assets::{
    AssetCatalog as _, AssetError, BlobDeleter, BlobError, BlobFacts, BlobGcVerdict, BlobKey,
    BlobStore as _, CatalogError, GcClaim, GcObjectsError,
};
use liberty_core::{GcGrace, Limits, Sha256Hex};
use liberty_wire::UploadParams;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::harness::{Harness, body, dataset, digests, document, file, image, staged, uploader};
use super::png::noisy;
use crate::fakes::FakeBlobs;

/// Deletes a blob's objects once released, telling the test it started.
struct HeldDeleter {
    blobs: FakeBlobs,
    started: watch::Sender<bool>,
    release: watch::Receiver<bool>,
}

impl BlobDeleter for HeldDeleter {
    fn delete_blob<'a>(&'a self, sha256: &'a Sha256Hex) -> BoxFuture<'a, Result<(), BlobError>> {
        Box::pin(async move {
            self.started.send_replace(true);
            let mut release = self.release.clone();
            release.wait_for(|go| *go).await.unwrap();
            self.blobs.delete_blob(sha256).await
        })
    }
}

/// A collection deleting the blob of `bytes`, held until `release`.
struct HeldDeletion {
    gc: JoinHandle<Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError>>,
    release: watch::Sender<bool>,
}

/// Stores `bytes` under an old, unreferenced claim of project `p1`, then
/// starts its collection and waits until the deletion has begun.
async fn held_deletion(h: &Harness, bytes: &[u8]) -> HeldDeletion {
    let p1 = "p1".parse().unwrap();
    let real = digests(bytes);
    let facts = BlobFacts {
        sha256: real.sha256,
        sha1: real.sha1,
        size: real.size,
        probe: None,
    };
    let deadline = Limits::DEFAULT.assets.gc_delete_deadline;
    h.catalog.claim(&p1, &facts, deadline).await.unwrap();
    let key = BlobKey::blob(&real.sha256);
    h.blobs.put(&key, bytes.to_vec().into()).await.unwrap();
    h.catalog.mark_stored(&p1, &real.sha256).await.unwrap();
    h.catalog.advance(Duration::from_hours(8 * 24));

    let (started_tx, mut started) = watch::channel(false);
    let (release, release_rx) = watch::channel(false);
    let deleter = HeldDeleter {
        blobs: h.blobs.clone(),
        started: started_tx,
        release: release_rx,
    };
    let catalog = h.catalog.clone();
    let claim = GcClaim {
        project: p1,
        sha256: real.sha256,
    };
    let gc = tokio::spawn(async move {
        catalog
            .gc_release(&claim, GcGrace::DEFAULT, deadline, &deleter)
            .await
    });
    started.wait_for(|on| *on).await.unwrap();
    HeldDeletion { gc, release }
}

#[tokio::test]
async fn upload_during_gc_delete_waits_for_it() {
    let h = Harness::new().await;
    let bytes = b"bytes a collection is deleting".to_vec();
    let deletion = held_deletion(&h, &bytes).await;

    let service = Arc::clone(&h.service);
    let ds = dataset("p1", "production");
    let request = file("text/plain", UploadParams::default());
    let upload = tokio::spawn({
        let bytes = bytes.clone();
        async move {
            let who = uploader();
            service.upload(&ds, request, body(bytes), &who).await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !upload.is_finished(),
        "the upload waits while the blob is deleted"
    );

    deletion.release.send_replace(true);
    let verdict = deletion.gc.await.unwrap().unwrap().unwrap();
    assert_eq!(verdict, BlobGcVerdict::Deleted);
    let outcome = upload.await.unwrap().unwrap();
    assert!(document(&outcome).1);
    let key = BlobKey::blob(&digests(&bytes).sha256);
    let stored = h.blobs.get(&key, None).await.unwrap();
    assert_eq!(
        stored.into_bytes().await.unwrap(),
        bytes,
        "stored after the delete"
    );
}

#[tokio::test(start_paused = true)]
async fn claim_gives_up_with_busy_after_twice_the_delete_deadline() {
    let h = Harness::new().await;
    let bytes = b"bytes a collection never finishes deleting".to_vec();
    let _deletion = held_deletion(&h, &bytes).await;

    let started = tokio::time::Instant::now();
    let ds = dataset("p1", "production");
    let request = file("text/plain", UploadParams::default());
    let error = h.upload(&ds, request, bytes).await.unwrap_err();
    assert!(matches!(error, AssetError::Busy), "{error:?}");
    let waited = started.elapsed();
    let give_up = Limits::DEFAULT.assets.gc_delete_deadline * 2;
    assert!(waited >= give_up, "gave up after {waited:?}");
    assert!(
        waited <= give_up + Duration::from_secs(2),
        "gave up after {waited:?}"
    );
    assert_eq!(staged(&h.blobs).await, 0, "the staged upload was discarded");
}

#[tokio::test(start_paused = true)]
async fn an_image_claim_gives_up_with_busy_after_the_request_budget() {
    let mut limits = Limits::DEFAULT;
    limits.http.request_timeout = Duration::from_secs(5);
    let budget = limits.http.request_timeout;
    assert!(budget < limits.assets.gc_delete_deadline * 2);
    let h = Harness::with_limits(limits).await;
    let bytes = noisy(32, 32);
    let _deletion = held_deletion(&h, &bytes).await;

    let started = tokio::time::Instant::now();
    let ds = dataset("p1", "production");
    let error = h
        .upload(&ds, image(UploadParams::default()), bytes)
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::Busy), "{error:?}");
    let waited = started.elapsed();
    assert!(waited >= budget, "gave up after {waited:?}");
    assert!(
        waited <= budget + Duration::from_secs(2),
        "held its buffered body for {waited:?}"
    );
}
