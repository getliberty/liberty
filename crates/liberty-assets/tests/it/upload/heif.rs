//! AVIF and HEIC uploads (plan Q7): stored and served as originals, sized
//! from the HEIF `meta` box, with header facts only. Pending fixtures
//! `upload-avif` and `upload-heic`.

use bytes::Bytes;
use liberty_assets::{AssetError, UnsupportedKind};
use liberty_image::exec::{ExecOptions, transform};
use liberty_image::params::TransformParams;
use liberty_value::Value;
use liberty_wire::UploadParams;

use super::harness::{Harness, dataset, document, image, text};
use super::png::png;
use super::sha1_hex;

/// A real AVIF (our encoder's), `width × height`, with an alpha plane.
fn avif(width: u32, height: u32) -> Vec<u8> {
    let source = Bytes::from(png(width, height, |x, _| {
        [9, 90, 200, if x == 0 { 0 } else { 255 }]
    }));
    let params = TransformParams::parse("fm=avif&q=50").unwrap();
    transform(&source, &params, None, &ExecOptions::default())
        .unwrap()
        .1
        .to_vec()
}

#[tokio::test]
async fn avif_upload_is_stored_with_its_header_size() {
    let h = Harness::new().await;
    let bytes = avif(30, 20);
    let ds = dataset("p1", "production");
    let outcome = h
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    let (doc, new) = document(&outcome);
    assert!(new);
    let id = format!("image-{}-30x20-avif", sha1_hex(&bytes));
    assert_eq!(text(doc, "_id"), id);
    assert_eq!(text(doc, "mimeType"), "image/avif");
    assert_eq!(text(doc, "extension"), "avif");
    let metadata = doc.get("metadata").unwrap();
    let dimensions = metadata.get("dimensions").unwrap();
    assert_eq!(dimensions.get("height").and_then(Value::as_f64), Some(20.0));
    assert_eq!(
        metadata.get("hasAlpha").and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        metadata.get("lqip").is_none(),
        "header facts only: no decoder"
    );
}

#[tokio::test]
async fn container_uploads_without_an_image_are_400() {
    let h = Harness::new().await;
    let mp4 = b"\0\0\0\x14ftypisom\0\0\x02\0mp41\0\0\0\x08moov".to_vec();
    let error = h
        .upload(
            &dataset("p1", "production"),
            image(UploadParams::default()),
            mp4,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, AssetError::Unsupported(UnsupportedKind::ImageType)),
        "{error:?}"
    );
}

#[tokio::test]
async fn unreadable_heif_upload_is_422() {
    let h = Harness::new().await;
    let mut bytes = avif(8, 8);
    // Cut inside the `meta` box (it follows the 4-brand `ftyp` here).
    bytes.truncate(60);
    let error = h
        .upload(
            &dataset("p1", "production"),
            image(UploadParams::default()),
            bytes,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, AssetError::InvalidImage(_)), "{error:?}");
}
