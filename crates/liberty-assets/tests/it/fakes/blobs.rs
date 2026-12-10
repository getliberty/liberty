//! [`FakeBlobs`]: a real blob store (in memory or in a temp directory)
//! behind a wrapper that counts calls and deletes and injects failures
//! ([`Faults`]). Clones share one store and one fault set, so a test keeps
//! a handle on the store it gave a service.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::BoxStream;
use liberty_assets::{
    BackendKind, BlobBody, BlobConfig, BlobError, BlobKey, BlobPrefix, BlobStore, ByteRange,
    DerivedCursor, DerivedSources, ObjectStoreBlobs, StaleStaging, Stored,
};
use liberty_core::Limits;
use tokio::sync::Notify;

/// A store call that can be made to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Call {
    /// `put` (`put_stream` does not fail: staging writes succeed).
    Put,
    /// `get`.
    Get,
    /// `copy` (a promotion's first step).
    Copy,
    /// `staging_older_than`.
    StagingList,
    /// `contains`.
    Contains,
}

/// The failures a test injects.
#[derive(Default)]
pub(crate) struct Faults {
    /// These calls fail as a store outage.
    pub(crate) calls: HashSet<Call>,
    /// Deletes of these keys fail with this kind.
    pub(crate) deletes: HashMap<String, BackendKind>,
    /// Every delete fails with this kind.
    pub(crate) every_delete: Option<BackendKind>,
    /// Each `put` waits for this, then panics.
    pub(crate) put_panics_after: Option<Arc<Notify>>,
}

/// A store that counts calls and deletes and fails on request.
#[derive(Clone)]
pub(crate) struct FakeBlobs {
    inner: ObjectStoreBlobs,
    calls: Arc<AtomicU64>,
    deletes: Arc<Mutex<HashMap<String, u32>>>,
    attempts: Arc<Mutex<Vec<String>>>,
    faults: Arc<Mutex<Faults>>,
}

fn injected(kind: BackendKind, what: &str) -> BlobError {
    BlobError::Backend {
        kind,
        source: format!("injected failure: {what}").into(),
    }
}

impl FakeBlobs {
    pub(crate) async fn memory() -> Self {
        Self::from_config(&BlobConfig::from_url("memory://").expect("memory URL")).await
    }

    /// A store in `dir` (whose files' times a test can set).
    pub(crate) async fn file(dir: &std::path::Path) -> Self {
        let url = url::Url::from_directory_path(dir).expect("absolute temp dir");
        Self::from_config(&BlobConfig::from_url(url.as_str()).expect("file URL")).await
    }

    pub(crate) async fn from_config(config: &BlobConfig) -> Self {
        let inner = config.connect(Limits::DEFAULT.assets.blob).await;
        Self::wrap(inner.expect("blob store"))
    }

    pub(crate) fn wrap(inner: ObjectStoreBlobs) -> Self {
        Self {
            inner,
            calls: Arc::default(),
            deletes: Arc::default(),
            attempts: Arc::default(),
            faults: Arc::default(),
        }
    }

    pub(crate) fn inner(&self) -> &ObjectStoreBlobs {
        &self.inner
    }

    pub(crate) fn faults(&self) -> MutexGuard<'_, Faults> {
        self.faults.lock().expect("lock")
    }

    /// Deletes of `key` fail (as `Other`: not a store outage) from now on.
    pub(crate) fn fail_deletes_of(&self, key: &BlobKey) {
        self.faults()
            .deletes
            .insert(key.as_str().to_owned(), BackendKind::Other);
    }

    /// Every injected failure is cleared.
    pub(crate) fn heal(&self) {
        *self.faults() = Faults::default();
    }

    /// Calls of any method so far.
    pub(crate) fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// How many deletes of `key` succeeded.
    pub(crate) fn deletes_of(&self, key: &BlobKey) -> u32 {
        let deletes = self.deletes.lock().expect("lock");
        deletes.get(key.as_str()).copied().unwrap_or(0)
    }

    /// Every key a delete was tried on, in order.
    pub(crate) fn attempts(&self) -> Vec<String> {
        self.attempts.lock().expect("lock").clone()
    }

    pub(crate) async fn exists(&self, key: &BlobKey) -> bool {
        match self.inner.get(key, None).await {
            Ok(_) => true,
            Err(BlobError::NotFound(_)) => false,
            Err(error) => panic!("reading {key:?}: {error}"),
        }
    }

    pub(crate) async fn put_bytes(&self, key: &BlobKey) {
        let bytes = Bytes::from_static(b"bytes");
        self.inner.put(key, bytes).await.expect("put");
    }

    fn count(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }

    /// `call` fails from now on.
    pub(crate) fn fail(&self, call: Call) {
        self.faults().calls.insert(call);
    }

    /// Counts a call, failing it as a store outage when it is set to fail.
    fn call(&self, call: Call) -> Result<(), BlobError> {
        self.count();
        if self.faults().calls.contains(&call) {
            return Err(injected(BackendKind::Unavailable, &format!("{call:?}")));
        }
        Ok(())
    }
}

impl BlobStore for FakeBlobs {
    const PUT_STREAM_BUFFER_BYTES: u64 = ObjectStoreBlobs::PUT_STREAM_BUFFER_BYTES;

    async fn put(&self, key: &BlobKey, bytes: Bytes) -> Result<(), BlobError> {
        self.call(Call::Put)?;
        let panics_after = self.faults().put_panics_after.clone();
        if let Some(release) = panics_after {
            release.notified().await;
            panic!("injected panic in put of {key:?}");
        }
        self.inner.put(key, bytes).await
    }

    async fn put_stream(
        &self,
        key: &BlobKey,
        body: BoxStream<'_, Result<Bytes, BlobError>>,
    ) -> Result<Stored, BlobError> {
        self.count();
        self.inner.put_stream(key, body).await
    }

    async fn get(&self, key: &BlobKey, range: Option<ByteRange>) -> Result<BlobBody, BlobError> {
        self.call(Call::Get)?;
        self.inner.get(key, range).await
    }

    async fn copy(&self, from: &BlobKey, to: &BlobKey) -> Result<(), BlobError> {
        self.call(Call::Copy)?;
        self.inner.copy(from, to).await
    }

    async fn contains(&self, key: &BlobKey) -> Result<bool, BlobError> {
        self.call(Call::Contains)?;
        self.inner.contains(key).await
    }

    async fn derived_sources(
        &self,
        after: Option<&DerivedCursor>,
        limit: usize,
    ) -> Result<DerivedSources, BlobError> {
        self.count();
        self.inner.derived_sources(after, limit).await
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), BlobError> {
        self.count();
        let name = key.as_str().to_owned();
        self.attempts.lock().expect("lock").push(name.clone());
        let fault = {
            let faults = self.faults();
            faults
                .every_delete
                .or_else(|| faults.deletes.get(&name).copied())
        };
        if let Some(kind) = fault {
            return Err(injected(kind, &name));
        }
        self.inner.delete(key).await?;
        *self.deletes.lock().expect("lock").entry(name).or_default() += 1;
        Ok(())
    }

    async fn delete_prefix(&self, prefix: &BlobPrefix) -> Result<u64, BlobError> {
        self.count();
        self.inner.delete_prefix(prefix).await
    }

    async fn staging_older_than(
        &self,
        age: Duration,
        limit: usize,
    ) -> Result<Vec<StaleStaging>, BlobError> {
        self.call(Call::StagingList)?;
        self.inner.staging_older_than(age, limit).await
    }
}
