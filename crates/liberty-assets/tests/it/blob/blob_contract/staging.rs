//! The contract cases of staged uploads: hashing on the way in,
//! promotion, the cap, and the GC's listing.

use std::time::{Duration, SystemTime};

use liberty_assets::{
    BlobDeleter as _, BlobError, BlobKey, BlobPrefix, BlobStore as _, StagedBlob, StaleStaging,
};

use super::harness::{Harness, PART, chunks, pattern, read};

pub(super) async fn staged_blob_is_promoted_to_its_content_key(h: Harness) {
    let bytes = pattern(PART + 5);
    let staged = StagedBlob::write(&h.blobs, chunks(&bytes, 1 << 20), u64::MAX)
        .await
        .expect("stage");
    let digests = staged.digests().clone();
    assert_eq!(digests.size, bytes.len() as u64);
    let key = staged.promote(&h.blobs).await.expect("promote");
    assert_eq!(key, BlobKey::blob(&digests.sha256));
    assert_eq!(read(&h, &key, None).await, bytes);
    assert_eq!(
        h.blobs
            .delete_prefix(&BlobPrefix::staging())
            .await
            .expect("list staging"),
        0
    );
    // Not one of `sha(0..SOURCES)`: remove it here.
    h.blobs
        .delete_blob(&digests.sha256)
        .await
        .expect("delete promoted blob");
    h.finish().await;
}

pub(super) async fn staging_over_the_cap_is_too_large_and_leaves_nothing(h: Harness) {
    let bytes = pattern(PART + 5);
    match StagedBlob::write(&h.blobs, chunks(&bytes, 1 << 20), PART as u64).await {
        Err(BlobError::TooLarge { limit }) => assert_eq!(limit, PART as u64),
        other => panic!("expected TooLarge, got {other:?}"),
    }
    assert_eq!(
        h.blobs
            .delete_prefix(&BlobPrefix::staging())
            .await
            .expect("list staging"),
        0
    );
    h.finish().await;
}

pub(super) async fn unfinished_staging_is_listed_once_old_enough(h: Harness) {
    let staged = StagedBlob::write(&h.blobs, chunks(&pattern(100), 10), u64::MAX)
        .await
        .expect("stage");
    if let Some(bucket) = h.bucket() {
        host_clock_passes(bucket.last_modified(staged.key().as_str()).await).await;
    }
    let listed = h
        .blobs
        .staging_older_than(Duration::ZERO, 10)
        .await
        .expect("list staging");
    assert_eq!(
        listed.iter().map(|stale| &stale.key).collect::<Vec<_>>(),
        [staged.key()]
    );
    let none: Vec<StaleStaging> = Vec::new();
    assert_eq!(
        h.blobs
            .staging_older_than(Duration::from_hours(1), 10)
            .await
            .expect("list staging"),
        none
    );
    assert_eq!(
        h.blobs
            .staging_older_than(Duration::ZERO, 0)
            .await
            .expect("list staging"),
        none
    );
    staged.discard(&h.blobs).await.expect("discard");
    h.finish().await;
}

/// Most a store's clock may run ahead of this host's in this case.
const MAX_CLOCK_SKEW: Duration = Duration::from_secs(2);

/// Waits until this host's clock has passed `stamp`, the store's own
/// `last_modified`. A remote store stamps with its clock while
/// `staging_older_than` compares with this host's (the GC's ages are
/// hours, so seconds of skew never matter there); at age zero a store a
/// few milliseconds ahead (the dev `RustFS` runs in a VM) hides the
/// object. A skew beyond [`MAX_CLOCK_SKEW`] fails the case.
async fn host_clock_passes(stamp: SystemTime) {
    // `Err` (the stamp is not later than now): nothing to wait for.
    if let Ok(ahead) = stamp.duration_since(SystemTime::now()) {
        assert!(
            ahead <= MAX_CLOCK_SKEW,
            "the store's clock runs {ahead:?} ahead of this host's"
        );
        tokio::time::sleep(ahead + Duration::from_millis(1)).await;
    }
}
