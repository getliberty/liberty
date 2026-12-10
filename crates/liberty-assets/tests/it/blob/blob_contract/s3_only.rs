//! What only the S3 adapter does: the startup bucket check, aborting a
//! multipart upload whose `put_stream` future is dropped, and a store's
//! empty response where a body is expected.

use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream;
use liberty_assets::{BlobConfig, BlobConfigError, BlobKey, BlobStore as _};
use liberty_core::Limits;

use super::harness::{Harness, PART, pattern, sha};
use super::rustfs::Bucket;
use crate::fakes::{Answer, FakeS3};

#[tokio::test]
async fn a_missing_bucket_is_a_configuration_error_at_connect() {
    let config = BlobConfig::from_url(&Bucket::missing_url()).expect("s3 URL");
    match config.connect(Limits::DEFAULT.assets.blob).await {
        Err(BlobConfigError::BucketMissing(bucket)) => {
            assert!(bucket.starts_with("liberty-test-missing-"), "{bucket}");
        }
        other => panic!("expected BucketMissing, got {other:?}"),
    }
}

#[tokio::test]
async fn a_dropped_multipart_upload_is_aborted() {
    let h = Harness::s3().await;
    let bucket = h.bucket().expect("an S3 harness");
    // Two parts, then a body that never ends: the upload starts and waits.
    let body = stream::iter([Ok(pattern(PART)), Ok(pattern(PART))])
        .chain(stream::pending())
        .boxed();
    let key = BlobKey::blob(&sha(3));
    let mut upload = Box::pin(h.blobs.put_stream(&key, body));
    let started = async {
        while bucket.incomplete_uploads().await == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        outcome = &mut upload => panic!("a body that never ends finished: {outcome:?}"),
        ready = tokio::time::timeout(Duration::from_secs(10), started) => {
            ready.expect("the multipart upload started within 10 s");
        }
    }
    drop(upload);
    let aborted = async {
        while bucket.incomplete_uploads().await != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), aborted)
        .await
        .expect("the dropped upload is aborted within 10 s");
    h.finish().await;
}

/// A bulk delete (`POST ?delete`, which `object_store` uses for every
/// delete, the connect probe's included) answered 200 with no body (no
/// `DeleteResult` to read) is a typed error, never a panic in the
/// response body.
#[tokio::test]
async fn an_empty_bulk_delete_response_is_a_typed_error() {
    let fake = FakeS3::start(Answer::EmptyOk).await;
    match fake.config().connect(Limits::DEFAULT.assets.blob).await {
        Err(BlobConfigError::Unreachable { bucket, .. }) => assert_eq!(bucket, FakeS3::BUCKET),
        other => panic!("expected Unreachable, got {other:?}"),
    }
}
