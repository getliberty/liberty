//! The staging object of a file upload: promoted, or discarded when the
//! upload is refused or fails; never left behind except by a failed delete
//! after a successful copy (the GC removes it).

use liberty_assets::{AssetCatalog as _, AssetError, BackendKind, BlobFacts, BlobKey};
use liberty_core::{Limits, Sha256Hex};
use liberty_wire::UploadParams;

use crate::fakes::Call;

use super::harness::{Harness, dataset, digests, document, file, staged};

const BYTES: &[u8] = b"a file upload";

async fn upload_file(h: &Harness) -> Result<liberty_assets::UploadOutcome, AssetError> {
    let request = file("text/plain", UploadParams::default());
    h.upload(&dataset("p1", "production"), request, BYTES.to_vec())
        .await
}

#[tokio::test]
async fn failed_promotion_copy_leaves_no_staging_object() {
    let h = Harness::new().await;
    h.blobs.fail(Call::Copy);
    let error = upload_file(&h).await.unwrap_err();
    assert!(matches!(error, AssetError::Blob(_)), "{error:?}");
    assert_eq!(staged(&h.blobs).await, 0);
}

#[tokio::test]
async fn failed_staging_delete_after_the_copy_still_stores_the_file() {
    let h = Harness::new().await;
    h.blobs.faults().every_delete = Some(BackendKind::Unavailable);
    let outcome = upload_file(&h).await.unwrap();
    assert!(document(&outcome).1);
    let key = BlobKey::blob(&digests(BYTES).sha256);
    assert!(h.blobs.exists(&key).await, "promoted");
    let sha256 = digests(BYTES).sha256;
    assert!(h.catalog.state().rows[&sha256].stored, "marked stored");
    assert_eq!(staged(&h.blobs).await, 1, "left for the GC");
}

#[tokio::test]
async fn file_collision_leaves_no_staging_object() {
    let h = Harness::new().await;
    let p1 = "p1".parse().unwrap();
    let forged = BlobFacts {
        sha256: Sha256Hex::from_bytes([7; 32]),
        sha1: digests(BYTES).sha1,
        size: 1,
        probe: None,
    };
    let deadline = Limits::DEFAULT.assets.gc_delete_deadline;
    h.catalog.claim(&p1, &forged, deadline).await.unwrap();
    h.catalog.mark_stored(&p1, &forged.sha256).await.unwrap();
    let error = upload_file(&h).await.unwrap_err();
    assert!(matches!(error, AssetError::HashCollision), "{error:?}");
    assert_eq!(staged(&h.blobs).await, 0);
}

#[tokio::test]
async fn failed_import_field_lookup_discards_staging_before_the_claim() {
    use liberty_assets::{DocumentsError, ExpectedAssetId};

    let h = Harness::new().await;
    let digest = digests(BYTES);
    let id = format!("file-{}-txt", digest.sha1).parse().unwrap();
    let error = h
        .service
        .prepare_import(
            &dataset("p1", "production"),
            ExpectedAssetId::Exact(id),
            super::harness::body(BYTES.to_vec()),
            async |_| Err(DocumentsError::Forbidden),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::Forbidden), "{error:?}");
    assert_eq!(staged(&h.blobs).await, 0);
    assert!(!h.catalog.state().rows.contains_key(&digest.sha256));
}
