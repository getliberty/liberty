//! [`ObjectStoreBlobs`]: the [`BlobStore`] adapter over `object_store`
//! (S3/RustFS, local filesystem, in-memory), built by
//! [`super::BlobConfig::connect`].
//!
//! Every write is atomic and durable in each backend (S3 `PUT` and
//! `CompleteMultipartUpload`; the filesystem, built `with_fsync(true)`,
//! syncs a temp file, renames it into place and syncs the directory before
//! returning), so a reader never sees half a blob and an acknowledged blob
//! survives a crash. Reads stream; `delete_prefix` streams the listing into
//! a bulk delete (O(n) in the keys under the prefix, n / 1000 requests on
//! S3).

mod aborts;
mod connector;
mod errors;
mod listing;
mod multipart;
mod policy;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ::object_store::path::Path;
use ::object_store::{GetOptions, GetRange, ObjectStore, ObjectStoreExt as _, PutPayload};
use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{StreamExt as _, TryStreamExt as _};

pub(super) use aborts::DetachedAborts;
pub(super) use connector::HyperConnector;
pub(super) use listing::DerivedListing;
pub(super) use policy::{S3ClientPolicy, Schemes};

use super::staging::StagingId;
use super::{
    BlobBody, BlobConfigError, BlobError, BlobKey, BlobPrefix, BlobStore, ByteRange, DerivedCursor,
    DerivedSources, StaleStaging, Stored,
};

/// Blobs in an `object_store` backend.
#[derive(Debug, Clone)]
pub struct ObjectStoreBlobs {
    store: Arc<dyn ObjectStore>,
    aborts: DetachedAborts,
    derived: DerivedListing,
}

impl ObjectStoreBlobs {
    /// Bytes per multipart part: S3's minimum part size (every part but the
    /// last must reach it), and the largest body `put_stream` writes with
    /// one plain `PUT`. 10,000 parts (S3's maximum) of it cover 48 GiB, far
    /// above the file upload cap.
    pub const PART_SIZE: usize = 5 << 20;

    pub(super) fn new(
        store: Arc<dyn ObjectStore>,
        aborts: DetachedAborts,
        derived: DerivedListing,
    ) -> Self {
        Self {
            store,
            aborts,
            derived,
        }
    }
}

/// Checks once, at startup, that `bucket` exists and our credentials may
/// write and delete in it: one empty staging object is put and deleted
/// (two requests), so a missing bucket or a refused key is a configuration
/// error, not the first upload's failure. Writes are probed rather than a
/// listing because `object_store` types a write's 404 as "not found" but
/// not a listing's. Should the delete fail, the object is an ordinary
/// stale staging object for the GC.
pub(super) async fn probe(store: &dyn ObjectStore, bucket: &str) -> Result<(), BlobConfigError> {
    let probe = path(&BlobKey::staging(&StagingId::new()));
    store
        .put(&probe, PutPayload::new())
        .await
        .map_err(|error| errors::probe_failed(bucket, error))?;
    store
        .delete(&probe)
        .await
        .map_err(|error| errors::probe_failed(bucket, error))
}

fn path(key: &BlobKey) -> Path {
    Path::from(key.as_str())
}

impl BlobStore for ObjectStoreBlobs {
    const PUT_STREAM_BUFFER_BYTES: u64 = multipart::BUFFER_BYTES;

    async fn put(&self, key: &BlobKey, bytes: Bytes) -> Result<(), BlobError> {
        self.store
            .put(&path(key), bytes.into())
            .await
            .map(drop)
            .map_err(errors::backend)
    }

    async fn put_stream(
        &self,
        key: &BlobKey,
        body: BoxStream<'_, Result<Bytes, BlobError>>,
    ) -> Result<Stored, BlobError> {
        multipart::put_stream(&self.store, &self.aborts, key, &path(key), body).await
    }

    async fn get(&self, key: &BlobKey, range: Option<ByteRange>) -> Result<BlobBody, BlobError> {
        let options = GetOptions {
            range: range.map(|range| GetRange::Bounded(range.start()..range.end())),
            ..GetOptions::default()
        };
        let result = self
            .store
            .get_opts(&path(key), options)
            .await
            .map_err(|error| errors::at(key, error))?;
        let key = key.clone();
        let stream = result
            .into_stream()
            .map_err(move |error| errors::at(&key, error));
        Ok(BlobBody::Stream(stream.boxed()))
    }

    async fn copy(&self, from: &BlobKey, to: &BlobKey) -> Result<(), BlobError> {
        self.store
            .copy(&path(from), &path(to))
            .await
            .map_err(|error| errors::at(from, error))
    }

    async fn contains(&self, key: &BlobKey) -> Result<bool, BlobError> {
        match self.store.head(&path(key)).await {
            Ok(_) => Ok(true),
            Err(::object_store::Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(errors::at(key, error)),
        }
    }

    async fn derived_sources(
        &self,
        after: Option<&DerivedCursor>,
        limit: usize,
    ) -> Result<DerivedSources, BlobError> {
        listing::derived_sources(self.store.as_ref(), self.derived, after, limit).await
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), BlobError> {
        match self.store.delete(&path(key)).await {
            // Deleting a missing key succeeds (the port's contract; S3
            // answers 204 either way, the filesystem says "not found").
            Ok(()) | Err(::object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(errors::at(key, error)),
        }
    }

    async fn delete_prefix(&self, prefix: &BlobPrefix) -> Result<u64, BlobError> {
        let prefix = Path::from(prefix.as_str());
        let listed = self
            .store
            .list(Some(&prefix))
            .map_ok(|meta| meta.location)
            .boxed();
        let mut deleted = self.store.delete_stream(listed);
        let mut count = 0;
        while let Some(outcome) = deleted.next().await {
            match outcome {
                Ok(_) => count += 1,
                // Deleted by someone else between listing and deleting:
                // gone either way, as `delete` treats it.
                Err(::object_store::Error::NotFound { .. }) => {}
                Err(error) => return Err(errors::backend(error)),
            }
        }
        Ok(count)
    }

    async fn staging_older_than(
        &self,
        age: Duration,
        limit: usize,
    ) -> Result<Vec<StaleStaging>, BlobError> {
        // Before the epoch plus `age`: nothing can be that old.
        let Some(cutoff) = SystemTime::now().checked_sub(age) else {
            return Ok(Vec::new());
        };
        let prefix = Path::from(BlobPrefix::staging().as_str());
        let mut listed = self.store.list(Some(&prefix));
        let mut stale = Vec::new();
        while stale.len() < limit {
            let Some(meta) = listed.next().await else {
                break;
            };
            let meta = meta.map_err(errors::backend)?;
            let last_modified = SystemTime::from(meta.last_modified);
            if last_modified > cutoff {
                continue;
            }
            let Some(key) = BlobKey::staging_listed(meta.location.as_ref()) else {
                // Not written by us (no staging id): never deleted by us.
                tracing::warn!(
                    location = meta.location.as_ref(),
                    "a foreign object under the staging prefix is left alone"
                );
                continue;
            };
            stale.push(StaleStaging { key, last_modified });
        }
        Ok(stale)
    }
}
