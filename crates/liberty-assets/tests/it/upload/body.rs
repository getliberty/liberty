//! A request body that fails mid-stream (the client went away, its body
//! timed out) is the client's failure, [`AssetError::BodyRead`], never a
//! blob store failure; nothing is claimed or left staged.

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream;
use liberty_assets::{AssetError, BodyStream, UploadRequest};
use liberty_wire::UploadParams;

use super::harness::{Harness, dataset, file, image, staged, uploader};
use super::png::noisy;

/// `bytes`, then a broken connection.
fn broken_after(bytes: Vec<u8>) -> BodyStream {
    let broken = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "client went away");
    stream::iter([Ok(Bytes::from(bytes)), Err(broken)]).boxed()
}

async fn upload_broken(h: &Harness, request: UploadRequest) -> AssetError {
    let ds = dataset("p1", "production");
    let body = broken_after(noisy(20, 20));
    h.service
        .upload(&ds, request, body, &uploader())
        .await
        .unwrap_err()
}

#[tokio::test]
async fn a_broken_image_body_is_a_body_read_failure() {
    let h = Harness::new().await;
    let error = upload_broken(&h, image(UploadParams::default())).await;
    assert!(matches!(error, AssetError::BodyRead(_)), "{error:?}");
    assert!(h.catalog.state().rows.is_empty(), "nothing claimed");
}

#[tokio::test]
async fn a_broken_file_body_is_a_body_read_failure_and_leaves_nothing_staged() {
    let h = Harness::new().await;
    let error = upload_broken(&h, file("text/plain", UploadParams::default())).await;
    assert!(matches!(error, AssetError::BodyRead(_)), "{error:?}");
    assert!(h.catalog.state().rows.is_empty(), "nothing claimed");
    assert_eq!(staged(&h.blobs).await, 0);
}
