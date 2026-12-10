//! The `BlobStore` contract, run against every adapter `BlobConfig` builds:
//! in-memory, the local filesystem (a tempdir) and S3 (a fresh bucket on the
//! dev `RustFS` of `deploy/dev/devenv.toml`, whose address `cargo xtask
//! verify` and `cargo xtask env` export). A missing `RustFS` fails the S3 tests;
//! they never skip.

mod derived;
mod harness;
mod keys;
mod rustfs;
mod s3_only;
mod staging;

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream;
use liberty_assets::{
    BlobDeleter as _, BlobError, BlobKey, BlobPrefix, BlobStore as _, ByteRange, Stored,
};

use derived::{
    contains_answers_whether_a_key_is_stored, derived_sources_page_through_every_source,
};
use staging::{
    staged_blob_is_promoted_to_its_content_key,
    staging_over_the_cap_is_too_large_and_leaves_nothing,
    unfinished_staging_is_listed_once_old_enough,
};

use harness::{Harness, PART, chunks, derived, pattern, read, sha};

async fn put_then_get_returns_bytes(h: Harness) {
    let key = BlobKey::blob(&sha(0));
    h.blobs
        .put(&key, Bytes::from_static(b"hello blob"))
        .await
        .expect("put");
    assert_eq!(
        read(&h, &key, None).await,
        Bytes::from_static(b"hello blob")
    );
    h.finish().await;
}

async fn get_range_returns_slice(h: Harness) {
    let key = BlobKey::blob(&sha(0));
    h.blobs.put(&key, pattern(1000)).await.expect("put");
    let slice = read(&h, &key, Some(ByteRange::new(10, 20).expect("non-empty"))).await;
    assert_eq!(slice, pattern(1000).slice(10..20));
    h.finish().await;
}

async fn get_missing_is_typed_not_found(h: Harness) {
    let key = BlobKey::blob(&sha(1));
    match h.blobs.get(&key, None).await {
        Err(BlobError::NotFound(missing)) => assert_eq!(missing, key),
        other => panic!("expected NotFound, got {other:?}"),
    }
    h.finish().await;
}

async fn put_same_key_twice_is_idempotent(h: Harness) {
    let key = BlobKey::blob(&sha(0));
    h.blobs.put(&key, pattern(64)).await.expect("first put");
    h.blobs
        .put(&key, pattern(64))
        .await
        .expect("second put of the same bytes");
    assert_eq!(read(&h, &key, None).await, pattern(64));
    h.finish().await;
}

async fn put_stream_over_part_size_uses_multipart(h: Harness) {
    let key = BlobKey::blob(&sha(2));
    let bytes = pattern(2 * PART + 17);
    let stored = h
        .blobs
        .put_stream(&key, chunks(&bytes, 64 * 1024))
        .await
        .expect("put_stream");
    assert_eq!(
        stored,
        Stored::Multipart {
            bytes: bytes.len() as u64,
            parts: 3
        }
    );
    assert_eq!(read(&h, &key, None).await, bytes);
    h.finish().await;
}

async fn put_stream_of_one_large_chunk_is_cut_into_parts(h: Harness) {
    let key = BlobKey::blob(&sha(2));
    let bytes = pattern(3 * PART);
    let stored = h
        .blobs
        .put_stream(&key, stream::iter([Ok(bytes.clone())]).boxed())
        .await
        .expect("put_stream");
    assert_eq!(
        stored,
        Stored::Multipart {
            bytes: bytes.len() as u64,
            parts: 3
        }
    );
    assert_eq!(read(&h, &key, None).await, bytes);
    h.finish().await;
}

async fn put_stream_under_part_size_is_one_put(h: Harness) {
    let key = BlobKey::blob(&sha(2));
    let bytes = pattern(PART);
    let stored = h
        .blobs
        .put_stream(&key, chunks(&bytes, 100_000))
        .await
        .expect("put_stream");
    assert_eq!(
        stored,
        Stored::OnePut {
            bytes: bytes.len() as u64
        }
    );
    assert_eq!(read(&h, &key, None).await, bytes);
    h.finish().await;
}

async fn put_stream_body_error_stores_nothing(h: Harness) {
    let key = BlobKey::blob(&sha(2));
    let bytes = pattern(PART + 1);
    let failing = chunks(&bytes, 1 << 20).chain(stream::iter([Err(BlobError::Body(
        std::io::Error::other("client went away"),
    ))]));
    match h.blobs.put_stream(&key, failing.boxed()).await {
        Err(BlobError::Body(_)) => {}
        other => panic!("expected the body's error, got {other:?}"),
    }
    assert!(matches!(
        h.blobs.get(&key, None).await,
        Err(BlobError::NotFound(_))
    ));
    h.finish().await;
}

async fn copy_then_get_returns_bytes(h: Harness) {
    let (from, to) = (BlobKey::blob(&sha(0)), BlobKey::blob(&sha(1)));
    h.blobs.put(&from, pattern(300)).await.expect("put");
    h.blobs.copy(&from, &to).await.expect("copy");
    assert_eq!(read(&h, &to, None).await, pattern(300));
    h.finish().await;
}

async fn delete_prefix_removes_derivatives_only_of_that_source(h: Harness) {
    for key in [
        BlobKey::blob(&sha(0)),
        derived(0, 1),
        derived(0, 2),
        derived(1, 1),
    ] {
        h.blobs
            .put(&key, Bytes::from_static(b"x"))
            .await
            .expect("put");
    }
    let removed = h
        .blobs
        .delete_prefix(&BlobPrefix::derived_of(&sha(0)))
        .await
        .expect("delete");
    assert_eq!(removed, 2);
    for gone in [derived(0, 1), derived(0, 2)] {
        assert!(matches!(
            h.blobs.get(&gone, None).await,
            Err(BlobError::NotFound(_))
        ));
    }
    assert_eq!(
        read(&h, &derived(1, 1), None).await,
        Bytes::from_static(b"x")
    );
    assert_eq!(
        read(&h, &BlobKey::blob(&sha(0)), None).await,
        Bytes::from_static(b"x")
    );
    h.finish().await;
}

async fn delete_blob_removes_blob_and_its_derivatives(h: Harness) {
    for key in [
        BlobKey::blob(&sha(0)),
        derived(0, 1),
        BlobKey::blob(&sha(1)),
    ] {
        h.blobs
            .put(&key, Bytes::from_static(b"y"))
            .await
            .expect("put");
    }
    h.blobs.delete_blob(&sha(0)).await.expect("delete_blob");
    h.blobs
        .delete_blob(&sha(0))
        .await
        .expect("deleting twice is fine");
    for gone in [BlobKey::blob(&sha(0)), derived(0, 1)] {
        assert!(matches!(
            h.blobs.get(&gone, None).await,
            Err(BlobError::NotFound(_))
        ));
    }
    assert_eq!(
        read(&h, &BlobKey::blob(&sha(1)), None).await,
        Bytes::from_static(b"y")
    );
    h.finish().await;
}

/// One `#[tokio::test]` per (adapter, contract case).
macro_rules! contract {
    ($($case:ident),* $(,)?) => {
        mod memory { $( #[tokio::test] async fn $case() { super::$case(super::Harness::memory().await).await; } )* }
        mod file { $( #[tokio::test] async fn $case() { super::$case(super::Harness::file().await).await; } )* }
        mod s3 { $( #[tokio::test] async fn $case() { super::$case(super::Harness::s3().await).await; } )* }
    };
}

contract!(
    put_then_get_returns_bytes,
    get_range_returns_slice,
    get_missing_is_typed_not_found,
    put_same_key_twice_is_idempotent,
    put_stream_over_part_size_uses_multipart,
    put_stream_of_one_large_chunk_is_cut_into_parts,
    put_stream_under_part_size_is_one_put,
    put_stream_body_error_stores_nothing,
    copy_then_get_returns_bytes,
    delete_prefix_removes_derivatives_only_of_that_source,
    delete_blob_removes_blob_and_its_derivatives,
    staged_blob_is_promoted_to_its_content_key,
    staging_over_the_cap_is_too_large_and_leaves_nothing,
    unfinished_staging_is_listed_once_old_enough,
    contains_answers_whether_a_key_is_stored,
    derived_sources_page_through_every_source,
);
