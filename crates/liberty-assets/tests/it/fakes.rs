//! The fakes the cache, GC, upload and blob contract tests share: the
//! ports in memory (`AssetCatalog`, `AssetDocuments`, a recording
//! `BlobStore`) and one loopback S3 endpoint.

mod blobs;
mod catalog;
mod catalog_state;
mod documents;
mod s3;
mod upload_state;

pub(crate) use blobs::{Call, FakeBlobs};
pub(crate) use catalog::FakeCatalog;
pub(crate) use documents::FakeDocuments;
pub(crate) use s3::{Answer, FakeS3};
