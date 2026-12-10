//! Upload limits: the size caps while streaming and the decode budget
//! for metadata (the upload memory: `memory`).

use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream;
use liberty_assets::{AssetError, BlobStore as _, BodyStream};
use liberty_core::{AssetLimits, ImageLimits, Limits};
use liberty_image::exec::ExecError;
use liberty_value::Value;
use liberty_wire::UploadParams;

use super::harness::{Harness, dataset, document, file, image, uploader};
use super::png::noisy;

#[expect(clippy::large_types_passed_by_value, reason = "built once per test")]
pub(super) fn limits(assets: AssetLimits) -> Limits {
    Limits {
        assets,
        ..Limits::DEFAULT
    }
}

/// Two chunks of 600 bytes, then a body that never ends.
fn endless_after_1200_bytes() -> BodyStream {
    let chunk = || Ok(Bytes::from(vec![b'x'; 600]));
    stream::iter([chunk(), chunk()])
        .chain(stream::pending())
        .boxed()
}

pub(super) async fn within_5s<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .expect("finished in time")
}

#[tokio::test]
async fn upload_over_cap_is_refused_while_streaming() {
    let h = Harness::with_limits(limits(AssetLimits {
        max_image_upload_bytes: 1000,
        ..AssetLimits::DEFAULT
    }))
    .await;
    let (ds, who) = (dataset("p1", "production"), uploader());
    let upload = h.service.upload(
        &ds,
        image(UploadParams::default()),
        endless_after_1200_bytes(),
        &who,
    );
    let error = within_5s(upload).await.unwrap_err();
    assert!(
        matches!(error, AssetError::TooLarge { limit: 1000 }),
        "{error:?}"
    );
}

#[tokio::test]
async fn over_cap_is_413_and_staging_removed() {
    let h = Harness::with_limits(limits(AssetLimits {
        max_file_upload_bytes: 1000,
        ..AssetLimits::DEFAULT
    }))
    .await;
    let (ds, who) = (dataset("p1", "production"), uploader());
    let upload = h.service.upload(
        &ds,
        file("application/zip", UploadParams::default()),
        endless_after_1200_bytes(),
        &who,
    );
    let error = within_5s(upload).await.unwrap_err();
    assert!(
        matches!(error, AssetError::TooLarge { limit: 1000 }),
        "{error:?}"
    );
    let staged = h
        .blobs
        .staging_older_than(Duration::ZERO, 10)
        .await
        .unwrap();
    assert_eq!(staged, vec![], "no staging object left");
}

/// A harness whose decode budget refuses every metadata decode (and
/// counts it), so a test sees whether a decode was tried.
async fn refusing_decodes() -> Harness {
    Harness::with_limits(Limits {
        image: ImageLimits {
            max_input_pixels: 100,
            ..ImageLimits::DEFAULT
        },
        ..Limits::DEFAULT
    })
    .await
}

#[tokio::test]
async fn existing_image_document_skips_the_metadata_decode() {
    let h = refusing_decodes().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(20, 20);
    h.upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    assert_eq!(h.service.metadata_skipped(), 1);
    let again = h
        .upload(&ds, image(UploadParams::default()), bytes)
        .await
        .unwrap();
    assert!(!document(&again).1, "the existing document");
    assert!(again.metadata_skipped.is_none());
    assert_eq!(h.service.metadata_skipped(), 1, "no second decode");
}

#[tokio::test]
async fn huge_image_upload_is_stored_without_decoded_metadata() {
    let h = refusing_decodes().await;
    let ds = dataset("p1", "production");
    let outcome = h
        .upload(&ds, image(UploadParams::default()), noisy(20, 20))
        .await
        .unwrap();
    let skipped = outcome.metadata_skipped.as_ref().expect("metadata skipped");
    assert!(
        matches!(skipped.reason, ExecError::TooLarge { limit: 100, .. }),
        "{skipped:?}"
    );
    assert_eq!(h.service.metadata_skipped(), 1);
    let metadata = document(&outcome).0.get("metadata").unwrap();
    let width = metadata.get("dimensions").and_then(|d| d.get("width"));
    assert_eq!(width.and_then(Value::as_f64), Some(20.0));
    assert_eq!(
        metadata.get("hasAlpha").and_then(Value::as_bool),
        Some(false)
    );
    for key in ["isOpaque", "lqip", "blurHash", "thumbHash", "palette"] {
        assert!(metadata.get(key).is_none(), "{key} without a decode");
    }
}
