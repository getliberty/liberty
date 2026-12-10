//! An upload service over the shared fakes, and request helpers.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt as _;
use liberty_assets::{
    AssetError, BlobStore as _, BodyStream, ComputePool, ContentDigests, ContentHasher, Created,
    PublicCdnUrl, UploadKind, UploadOutcome, UploadRequest, UploadService, Uploader,
};
use liberty_core::{AclMode, ApiVersion, DatasetScope, Limits};
use liberty_store::{Author, DatasetHandle, WriteGrants};
use liberty_value::Value;
use liberty_wire::UploadParams;

use crate::fakes::{FakeBlobs, FakeCatalog, FakeDocuments};

/// The configured CDN base every document URL starts with.
pub(crate) const CDN: &str = "https://cdn.example.test";

pub(crate) type Service = UploadService<FakeBlobs, FakeCatalog, FakeDocuments>;

/// A service and handles on the fakes it runs over.
pub(crate) struct Harness {
    pub(crate) service: Arc<Service>,
    pub(crate) blobs: FakeBlobs,
    pub(crate) catalog: FakeCatalog,
    pub(crate) pool: Arc<ComputePool>,
}

impl Harness {
    pub(crate) async fn new() -> Self {
        Self::with_limits(Limits::DEFAULT).await
    }

    #[expect(clippy::large_types_passed_by_value, reason = "built once per test")]
    pub(crate) async fn with_limits(limits: Limits) -> Self {
        let blobs = FakeBlobs::memory().await;
        let catalog = FakeCatalog::default();
        let pool = Arc::new(ComputePool::new(&limits, NonZeroUsize::MIN).expect("pool"));
        let cdn = PublicCdnUrl::new(CDN).expect("CDN URL");
        let service = UploadService::new(
            blobs.clone(),
            catalog.clone(),
            catalog.documents(),
            Arc::clone(&pool),
            cdn,
            limits,
        )
        .expect("upload memory holds the largest image");
        Self {
            service: Arc::new(service),
            blobs,
            catalog,
            pool,
        }
    }

    /// Uploads `bytes` in one chunk into `ds`.
    pub(crate) async fn upload(
        &self,
        ds: &DatasetHandle,
        request: UploadRequest,
        bytes: Vec<u8>,
    ) -> Result<UploadOutcome, AssetError> {
        self.service
            .upload(ds, request, body(bytes), &uploader())
            .await
    }
}

/// The uploader of every test upload (the fakes do not check grants).
pub(crate) fn uploader() -> Uploader {
    Uploader {
        author: Author::new("uploader"),
        write_grants: WriteGrants::allow_all(),
        api_version: ApiVersion::V1,
    }
}

/// Dataset `name` of project `project`.
pub(crate) fn dataset(project: &str, name: &str) -> DatasetHandle {
    DatasetHandle {
        id: 1,
        scope: DatasetScope {
            project: project.parse().expect("project id"),
            dataset: name.parse().expect("dataset name"),
        },
        acl_mode: AclMode::Public,
    }
}

pub(crate) fn image(params: UploadParams) -> UploadRequest {
    UploadRequest {
        kind: UploadKind::Image,
        declared_type: None,
        params,
        provenance: None,
    }
}

pub(crate) fn file(declared: &str, params: UploadParams) -> UploadRequest {
    UploadRequest {
        kind: UploadKind::File,
        declared_type: Some(declared.parse().expect("MIME type")),
        params,
        provenance: None,
    }
}

/// `bytes` as one chunk.
pub(crate) fn body(bytes: Vec<u8>) -> BodyStream {
    futures_util::stream::iter([Ok(Bytes::from(bytes))]).boxed()
}

/// The document an upload produced, and whether it was new.
pub(crate) fn document(outcome: &UploadOutcome) -> (&Value, bool) {
    match &outcome.document {
        Created::New(doc) => (doc.as_value(), true),
        Created::Existing(doc) => (doc.as_value(), false),
    }
}

/// `doc[key]` as text.
pub(crate) fn text<'a>(doc: &'a Value, key: &str) -> &'a str {
    doc.get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{key} in {doc:?}"))
}

/// The digests of `bytes`.
pub(crate) fn digests(bytes: &[u8]) -> ContentDigests {
    let mut hasher = ContentHasher::new(u64::MAX);
    hasher.update(bytes).expect("no cap");
    hasher.finish()
}

/// The staging objects left in `blobs`, of any age.
pub(crate) async fn staged(blobs: &FakeBlobs) -> usize {
    let listed = blobs.staging_older_than(Duration::ZERO, 100).await;
    listed.expect("staging listing").len()
}
