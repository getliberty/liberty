//! Uploads against the catalog protocol: claim → put → `mark_stored`,
//! collisions, a crashed put, shared blobs (a collection in progress:
//! `gc_delete`; staging objects of file uploads: `staging`).

use liberty_assets::{
    AssetCatalog as _, AssetError, BlobError, BlobFacts, BlobKey, BlobStore as _,
};
use liberty_core::{Limits, Sha256Hex};
use liberty_wire::UploadParams;

use super::harness::{Harness, dataset, digests, document, image, text};
use super::png::noisy;
use crate::fakes::Call;

#[tokio::test]
async fn same_bytes_in_two_datasets_share_one_blob_two_documents() {
    let h = Harness::new().await;
    let bytes = noisy(12, 12);
    for name in ["production", "staging"] {
        let ds = dataset("p1", name);
        let outcome = h
            .upload(&ds, image(UploadParams::default()), bytes.clone())
            .await
            .unwrap();
        let (doc, new) = document(&outcome);
        assert!(new, "a new document in {name}");
        assert!(text(doc, "path").contains(&format!("/{name}/")));
    }
    assert_eq!(h.catalog.state().rows.len(), 1, "one blob row");
}

#[tokio::test]
async fn sha1_collision_is_409_hash_collision() {
    let h = Harness::new().await;
    let p1 = "p1".parse().unwrap();
    let bytes = noisy(10, 10);
    let real = digests(&bytes);
    // A stored blob with the upload's SHA-1 and other bytes.
    let forged = BlobFacts {
        sha256: Sha256Hex::from_bytes([7; 32]),
        sha1: real.sha1,
        size: 1,
        probe: None,
    };
    let deadline = Limits::DEFAULT.assets.gc_delete_deadline;
    h.catalog.claim(&p1, &forged, deadline).await.unwrap();
    h.catalog.mark_stored(&p1, &forged.sha256).await.unwrap();
    let ds = dataset("p1", "production");
    let error = h
        .upload(&ds, image(UploadParams::default()), bytes)
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::HashCollision), "{error:?}");
    let stored = h.blobs.get(&BlobKey::blob(&real.sha256), None).await;
    assert!(
        matches!(stored, Err(BlobError::NotFound(_))),
        "nothing stored"
    );
}

#[tokio::test]
async fn crashed_put_is_retried_by_the_next_upload() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(14, 9);
    h.blobs.fail(Call::Put);
    let error = h
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::Blob(_)), "{error:?}");
    let sha256 = digests(&bytes).sha256;
    assert!(
        !h.catalog.state().rows[&sha256].stored,
        "no mark without the put"
    );

    h.blobs.heal();
    let outcome = h
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    assert!(document(&outcome).1);
    assert!(h.catalog.state().rows[&sha256].stored);
    let stored = h.blobs.get(&BlobKey::blob(&sha256), None).await.unwrap();
    assert_eq!(stored.into_bytes().await.unwrap(), bytes);
}
