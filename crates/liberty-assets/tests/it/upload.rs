//! The upload service on fakes (M4 Task A9): what an upload stores and
//! answers here; limits in `limits`, the catalog protocol in `protocol`.

mod body;
mod gc_delete;
pub(crate) mod harness;
mod heif;
mod limits;
mod memory;
pub(crate) mod png;
mod protocol;
mod provenance;
mod staging;

use liberty_assets::{AssetError, BlobKey, BlobStore as _, UnsupportedKind};
use liberty_value::Value;
use liberty_wire::{MetaSelection, UploadParams};

use self::harness::{Harness, dataset, document, file, image, text};
use self::png::{noisy, png};

fn sha1_hex(bytes: &[u8]) -> String {
    use sha1::Digest as _;
    hex::encode(sha1::Sha1::digest(bytes))
}

#[tokio::test]
async fn image_upload_creates_image_asset_with_sha1_id_and_dimensions() {
    let h = Harness::new().await;
    let bytes = png(64, 32, |x, _| [200, 10, 10, if x < 8 { 0 } else { 255 }]);
    let outcome = h
        .upload(
            &dataset("p1", "production"),
            image(UploadParams::default()),
            bytes.clone(),
        )
        .await
        .unwrap();
    let (doc, new) = document(&outcome);
    assert!(new);
    let sha1 = sha1_hex(&bytes);
    assert_eq!(text(doc, "_id"), format!("image-{sha1}-64x32-png"));
    assert_eq!(text(doc, "sha1hash"), sha1);
    assert_eq!(text(doc, "mimeType"), "image/png");
    let metadata = doc.get("metadata").unwrap();
    let dimensions = metadata.get("dimensions").unwrap();
    assert_eq!(dimensions.get("width").and_then(Value::as_f64), Some(64.0));
    assert_eq!(
        dimensions.get("aspectRatio").and_then(Value::as_f64),
        Some(2.0)
    );
    assert_eq!(
        metadata.get("isOpaque").and_then(Value::as_bool),
        Some(false)
    );
    assert!(metadata.get("lqip").is_some() && metadata.get("palette").is_some());
    assert!(outcome.metadata_skipped.is_none());
}

#[tokio::test]
async fn file_upload_uses_declared_mime_and_extension() {
    let h = Harness::new().await;
    let params = UploadParams {
        filename: Some("Report.PDF".into()),
        ..UploadParams::default()
    };
    let bytes = b"%PDF-1.4 a small document".to_vec();
    let outcome = h
        .upload(
            &dataset("p1", "production"),
            file("application/pdf", params),
            bytes.clone(),
        )
        .await
        .unwrap();
    let (doc, _) = document(&outcome);
    assert_eq!(text(doc, "_id"), format!("file-{}-pdf", sha1_hex(&bytes)));
    assert_eq!(text(doc, "mimeType"), "application/pdf");
    assert_eq!(text(doc, "originalFilename"), "Report.PDF");
    assert!(doc.get("metadata").is_none());
    let staged = h.blobs.staging_older_than(std::time::Duration::ZERO, 10);
    assert_eq!(
        staged.await.unwrap(),
        vec![],
        "the staging object was promoted"
    );
}

#[tokio::test]
async fn same_bytes_twice_deduplicates_to_same_document() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(20, 10);
    let first = h
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    let titled = UploadParams {
        title: Some("ignored on a re-upload".into()),
        ..UploadParams::default()
    };
    let second = h.upload(&ds, image(titled), bytes).await.unwrap();
    let ((first, _), (second, new)) = (document(&first), document(&second));
    assert!(!new);
    assert_eq!(text(first, "_id"), text(second, "_id"));
    assert!(
        second.get("title").is_none(),
        "the existing document, unchanged"
    );
}

#[tokio::test]
async fn empty_body_is_400() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    for request in [
        image(UploadParams::default()),
        file("text/plain", UploadParams::default()),
    ] {
        let error = h.upload(&ds, request, Vec::new()).await.unwrap_err();
        assert!(
            matches!(error, AssetError::Unsupported(UnsupportedKind::EmptyBody)),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn non_image_on_images_endpoint_is_400_unsupported() {
    let h = Harness::new().await;
    let error = h
        .upload(
            &dataset("p1", "production"),
            image(UploadParams::default()),
            b"plain text".to_vec(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, AssetError::Unsupported(UnsupportedKind::ImageType)),
        "{error:?}"
    );
}

#[tokio::test]
async fn corrupt_image_is_422() {
    let h = Harness::new().await;
    let mut bytes = noisy(40, 40);
    bytes.truncate(bytes.len() - 100);
    let ds = dataset("p1", "production");
    let error = h
        .upload(&ds, image(UploadParams::default()), bytes)
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::InvalidImage(_)), "{error:?}");
    assert!(
        h.catalog.state().rows.is_empty(),
        "nothing claimed for a refused upload"
    );
}

#[tokio::test]
async fn meta_none_omits_optional_metadata() {
    let h = Harness::new().await;
    let params = UploadParams {
        meta: MetaSelection::Listed(vec![]),
        ..UploadParams::default()
    };
    let ds = dataset("p1", "production");
    let outcome = h.upload(&ds, image(params), noisy(30, 20)).await.unwrap();
    let metadata = document(&outcome).0.get("metadata").unwrap();
    for key in [
        "lqip",
        "blurHash",
        "thumbHash",
        "palette",
        "exif",
        "location",
    ] {
        assert!(metadata.get(key).is_none(), "{key} with meta=none");
    }
    assert_eq!(
        metadata.get("isOpaque").and_then(Value::as_bool),
        Some(true)
    );
}

#[tokio::test]
async fn image_bytes_are_stored_under_their_sha256() {
    let h = Harness::new().await;
    let bytes = noisy(16, 16);
    let ds = dataset("p1", "production");
    h.upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    let digests = {
        let mut hasher = liberty_assets::ContentHasher::new(u64::MAX);
        hasher.update(&bytes).unwrap();
        hasher.finish()
    };
    let stored = h
        .blobs
        .get(&BlobKey::blob(&digests.sha256), None)
        .await
        .unwrap();
    assert_eq!(stored.into_bytes().await.unwrap(), bytes);
}
