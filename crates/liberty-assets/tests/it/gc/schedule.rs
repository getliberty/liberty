//! Time-bound behaviour: the store the sweeper deletes through
//! ([`deleter_store`]) with its client deadline. (The sweep cadence is the
//! server's periodic runner's.)

use std::time::{Duration, Instant};

use liberty_assets::{BlobConfig, BlobDeleter as _, BlobKey, deleter_store};
use liberty_core::Limits;

use super::sha;
use crate::fakes::FakeBlobs;
use crate::fakes::{Answer, FakeS3};

#[tokio::test]
async fn deleter_client_times_out_at_the_gc_deadline() {
    let s3 = FakeS3::start(Answer::StallReads).await;
    let deadline = Duration::from_millis(600);
    let mut limits = Limits::DEFAULT;
    limits.assets.gc_delete_deadline = deadline;
    let uploads = s3.connect(limits.assets.blob).await;
    let deleter = deleter_store(&s3.config(), &uploads, &limits)
        .await
        .expect("a second client");
    let started = Instant::now();
    let deleted = deleter.delete_blob(&sha(1)).await;
    assert!(deleted.is_err(), "a stalled store fails the delete");
    let slack = Duration::from_millis(400);
    let took = started.elapsed();
    assert!(
        took < deadline + slack,
        "the request with its retries took {took:?}"
    );
    // The store notices the client's close a moment after the error.
    let held = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let held = s3.held();
            if !held.is_empty() {
                return held;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stalled request reached the store and was closed");
    for open in held {
        assert!(open <= deadline + slack, "a request stayed open {open:?}");
    }
}

#[tokio::test]
async fn deleter_store_shares_an_in_process_store() {
    let config = BlobConfig::from_url("memory://").expect("memory URL");
    let limits = Limits::DEFAULT;
    let uploads = config.connect(limits.assets.blob).await.expect("store");
    let deleter = deleter_store(&config, &uploads, &limits)
        .await
        .expect("deleter");
    let key = BlobKey::blob(&sha(1));
    FakeBlobs::wrap(uploads).put_bytes(&key).await;
    assert!(
        FakeBlobs::wrap(deleter).exists(&key).await,
        "the deleter sees what uploads stored"
    );
}

#[tokio::test]
async fn deleter_store_connects_a_second_client_of_a_shared_store() {
    let dir = tempfile::tempdir().expect("temp dir");
    let url = url::Url::from_directory_path(dir.path()).expect("absolute temp dir");
    let config = BlobConfig::from_url(url.as_str()).expect("file URL");
    let limits = Limits::DEFAULT;
    let uploads = FakeBlobs::from_config(&config).await;
    let deleter = deleter_store(&config, uploads.inner(), &limits)
        .await
        .expect("deleter");
    let key = BlobKey::blob(&sha(1));
    uploads.put_bytes(&key).await;
    deleter.delete_blob(&sha(1)).await.expect("delete");
    assert!(!uploads.exists(&key).await, "both clients reach one store");
}
