//! The store under test (one per adapter) and the helpers every case uses.

use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::{self, BoxStream};
use liberty_assets::{
    BlobConfig, BlobDeleter as _, BlobError, BlobKey, BlobPrefix, BlobStore as _, ByteRange,
    ObjectStoreBlobs,
};
use liberty_core::{BlobTransportLimits, Limits, Sha256Hex};

use super::rustfs;

/// The part size every adapter uses for streamed writes.
pub(super) const PART: usize = ObjectStoreBlobs::PART_SIZE;

/// The transport budgets of every store under test.
const LIMITS: BlobTransportLimits = Limits::DEFAULT.assets.blob;

/// A store under test and what to remove when the test is done.
pub(super) struct Harness {
    pub(super) blobs: ObjectStoreBlobs,
    cleanup: Cleanup,
}

enum Cleanup {
    Nothing,
    Dir(
        #[expect(dead_code, reason = "held so the directory lives as long as the store")]
        tempfile::TempDir,
    ),
    Bucket(rustfs::Bucket),
}

impl Harness {
    pub(super) async fn memory() -> Self {
        let config = BlobConfig::from_url("memory://").expect("memory URL");
        Self {
            blobs: config.connect(LIMITS).await.expect("in-memory store"),
            cleanup: Cleanup::Nothing,
        }
    }

    pub(super) async fn file() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = url::Url::from_directory_path(dir.path()).expect("absolute temp dir");
        let config = BlobConfig::from_url(url.as_str()).expect("file URL");
        Self {
            blobs: config.connect(LIMITS).await.expect("filesystem store"),
            cleanup: Cleanup::Dir(dir),
        }
    }

    pub(super) async fn s3() -> Self {
        let bucket = rustfs::Bucket::create().await;
        let config = BlobConfig::from_url(&bucket.url()).expect("s3 URL");
        Self {
            blobs: config.connect(LIMITS).await.expect("S3 store"),
            cleanup: Cleanup::Bucket(bucket),
        }
    }

    /// The S3 bucket under the store, if it is one.
    pub(super) fn bucket(&self) -> Option<&rustfs::Bucket> {
        match &self.cleanup {
            Cleanup::Bucket(bucket) => Some(bucket),
            Cleanup::Nothing | Cleanup::Dir(_) => None,
        }
    }

    /// Removes every key the contract writes, then the bucket (S3): a key
    /// left behind fails the bucket deletion, so leaks are loud.
    pub(super) async fn finish(self) {
        for n in 0..SOURCES {
            self.blobs
                .delete_blob(&sha(n))
                .await
                .expect("delete blob and derivatives");
        }
        self.blobs
            .delete_prefix(&BlobPrefix::staging())
            .await
            .expect("delete staging");
        if let Cleanup::Bucket(bucket) = self.cleanup {
            bucket.delete().await;
        }
    }
}

/// How many distinct sources the contract uses (`sha(0..SOURCES)`).
pub(super) const SOURCES: u8 = 4;

pub(super) fn sha(n: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([n; 32])
}

pub(super) fn derived(source: u8, variant: u8) -> BlobKey {
    BlobKey::derived(&sha(source), &Sha256Hex::from_bytes([variant | 0x80; 32]))
}

pub(super) fn chunks(bytes: &Bytes, size: usize) -> BoxStream<'static, Result<Bytes, BlobError>> {
    let parts: Vec<_> = (0..bytes.len())
        .step_by(size)
        .map(|at| Ok(bytes.slice(at..(at + size).min(bytes.len()))))
        .collect();
    stream::iter(parts).boxed()
}

pub(super) fn pattern(len: usize) -> Bytes {
    (0..len)
        .map(|i| u8::try_from(i % 251).expect("below 251"))
        .collect::<Vec<_>>()
        .into()
}

pub(super) async fn read(h: &Harness, key: &BlobKey, range: Option<ByteRange>) -> Bytes {
    h.blobs
        .get(key, range)
        .await
        .expect("get")
        .into_bytes()
        .await
        .expect("read body")
}
