//! The sweeper over the PostgreSQL catalog ([`StoreAssetCatalog`]) on a
//! `#[sqlx::test]` database: the wiring the fake cannot prove (the store's
//! cursor, its release under the blob lock, the deleter it calls).
//! [`Observed`] wraps the real catalog only to record scans, hold two
//! nodes at the same point, or claim a blob between scan and release.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use liberty_assets::{
    AssetCatalog, BlobClaim, BlobDeleter, BlobError, BlobFacts, BlobGcVerdict, BlobKey,
    BlobStore as _, CatalogError, GcClaim, GcObjectsError, GcReport, GcScan, GcSweeper,
    StoreAssetCatalog,
};
use liberty_core::{GcGrace, ProjectId, Sha1Hex, Sha256Hex};
use liberty_store::{GcCursor, NewProject, Store, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Barrier;

use super::{policy, policy_with_batch, project};
use crate::fakes::FakeBlobs;

/// The real catalog, observed.
#[derive(Clone)]
struct Observed {
    inner: StoreAssetCatalog,
    /// The `after` of every scan, in order.
    scans: Arc<Mutex<Vec<Option<GcCursor>>>>,
    /// Every scan waits here once it has read its candidates.
    after_scan: Option<Arc<Barrier>>,
    /// Claimed again (by its own project) just before its release.
    reclaim: Option<BlobFacts>,
}

impl Observed {
    fn new(store: &Store) -> Self {
        Self {
            inner: StoreAssetCatalog::new(store.clone()),
            scans: Arc::default(),
            after_scan: None,
            reclaim: None,
        }
    }
}

impl AssetCatalog for Observed {
    type Cursor = GcCursor;

    async fn claim(
        &self,
        project: &ProjectId,
        blob: &BlobFacts,
        deadline: Duration,
    ) -> Result<BlobClaim, CatalogError> {
        self.inner.claim(project, blob, deadline).await
    }

    async fn mark_stored(
        &self,
        project: &ProjectId,
        sha256: &Sha256Hex,
    ) -> Result<(), CatalogError> {
        self.inner.mark_stored(project, sha256).await
    }

    async fn blob_by_sha1(
        &self,
        project: &ProjectId,
        sha1: &Sha1Hex,
    ) -> Result<Option<BlobFacts>, CatalogError> {
        self.inner.blob_by_sha1(project, sha1).await
    }

    async fn gc_candidates(
        &self,
        grace: GcGrace,
        after: Option<&GcCursor>,
        limit: u32,
    ) -> Result<GcScan<GcCursor>, CatalogError> {
        self.scans.lock().unwrap().push(after.cloned());
        let scan = self.inner.gc_candidates(grace, after, limit).await?;
        if let Some(barrier) = &self.after_scan {
            barrier.wait().await;
        }
        Ok(scan)
    }

    async fn gc_abandoned(
        &self,
        deadline: Duration,
        limit: u32,
    ) -> Result<Vec<Sha256Hex>, CatalogError> {
        self.inner.gc_abandoned(deadline, limit).await
    }

    async fn gc_release(
        &self,
        claim: &GcClaim,
        grace: GcGrace,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        if let Some(blob) = self.reclaim.as_ref().filter(|b| b.sha256 == claim.sha256) {
            assert_eq!(
                self.inner.claim(&claim.project, blob, deadline).await?,
                BlobClaim::Existing
            );
        }
        self.inner
            .gc_release(claim, grace, deadline, delete_objects)
            .await
    }

    async fn gc_resume(
        &self,
        sha256: &Sha256Hex,
        deadline: Duration,
        delete_objects: &dyn BlobDeleter,
    ) -> Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError> {
        self.inner.gc_resume(sha256, deadline, delete_objects).await
    }
}

/// A migrated store with project `p1`.
async fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            project("p1"),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    store
}

/// Uploads `n`'s bytes for `p1` as an upload does: claim, put,
/// `mark_stored`.
async fn upload(catalog: &Observed, blobs: &FakeBlobs, n: u8) -> BlobFacts {
    let facts = BlobFacts {
        sha256: Sha256Hex::from_bytes([n; 32]),
        sha1: Sha1Hex::from_bytes([n; 20]),
        size: 4,
        probe: None,
    };
    let p1 = project("p1");
    let claim = catalog
        .claim(&p1, &facts, policy().delete_deadline)
        .await
        .unwrap();
    assert_eq!(claim, BlobClaim::New);
    blobs
        .inner()
        .put(&BlobKey::blob(&facts.sha256), Bytes::from_static(b"blob"))
        .await
        .unwrap();
    catalog.mark_stored(&p1, &facts.sha256).await.unwrap();
    facts
}

/// Moves every claim back past the default grace period (seven days).
async fn age_claims(connect: &PgConnectOptions) {
    let pool = PgPoolOptions::new().connect_lazy_with(connect.clone());
    sqlx::query("UPDATE asset_claims SET last_claimed = now() - interval '8 days'")
        .execute(&pool)
        .await
        .unwrap();
}

async fn sweep(sweeper: &mut GcSweeper<FakeBlobs, Observed>) -> GcReport {
    sweeper.sweep().await.expect("sweep")
}

#[sqlx::test]
async fn sweeper_over_store_deletes_an_orphan_after_grace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, blobs) = (store(pool, &connect).await, FakeBlobs::memory().await);
    let catalog = Observed::new(&store);
    let orphan = upload(&catalog, &blobs, 1).await;
    let young = upload(&catalog, &blobs, 2).await;
    age_claims(&connect).await;
    catalog
        .claim(&project("p1"), &young, policy().delete_deadline)
        .await
        .unwrap();

    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!((report.candidates, report.verdicts.deleted), (1, 1));
    assert!(!blobs.exists(&BlobKey::blob(&orphan.sha256)).await);
    let p1 = project("p1");
    assert_eq!(catalog.blob_by_sha1(&p1, &orphan.sha1).await.unwrap(), None);
    assert!(
        blobs.exists(&BlobKey::blob(&young.sha256)).await,
        "within grace"
    );
}

#[sqlx::test]
async fn sweeper_over_store_keeps_a_blob_claimed_between_scan_and_release(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, blobs) = (store(pool, &connect).await, FakeBlobs::memory().await);
    let mut catalog = Observed::new(&store);
    let blob = upload(&catalog, &blobs, 1).await;
    age_claims(&connect).await;
    catalog.reclaim = Some(blob.clone());

    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.candidates, 1);
    assert_eq!(report.verdicts.recently_claimed, 1);
    assert_eq!(blobs.deletes_of(&BlobKey::blob(&blob.sha256)), 0);
    assert!(blobs.exists(&BlobKey::blob(&blob.sha256)).await);
    let p1 = project("p1");
    assert!(
        catalog
            .blob_by_sha1(&p1, &blob.sha1)
            .await
            .unwrap()
            .is_some()
    );
}

#[sqlx::test]
async fn sweeper_over_store_two_nodes_delete_once(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, blobs) = (store(pool, &connect).await, FakeBlobs::memory().await);
    let mut catalog = Observed::new(&store);
    let mut orphans = Vec::new();
    for n in 1..=5 {
        orphans.push(upload(&catalog, &blobs, n).await.sha256);
    }
    age_claims(&connect).await;
    // Both nodes scan (and see all five) before either releases.
    catalog.after_scan = Some(Arc::new(Barrier::new(2)));
    let mut node_a = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    let mut node_b = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    let (a, b) = tokio::join!(sweep(&mut node_a), sweep(&mut node_b));
    assert_eq!((a.candidates, b.candidates), (5, 5));
    assert_eq!(a.verdicts.deleted + b.verdicts.deleted, 5);
    for sha256 in &orphans {
        assert_eq!(blobs.deletes_of(&BlobKey::blob(sha256)), 1);
        assert!(!blobs.exists(&BlobKey::blob(sha256)).await);
    }
}

#[sqlx::test]
async fn sweeper_over_store_resumes_after_a_full_batch(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, blobs) = (store(pool, &connect).await, FakeBlobs::memory().await);
    let catalog = Observed::new(&store);
    for n in 1..=5 {
        upload(&catalog, &blobs, n).await;
    }
    age_claims(&connect).await;
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog.clone(), policy_with_batch(2));
    let first = sweep(&mut sweeper).await;
    assert_eq!((first.candidates, first.scan_wrapped), (2, false));
    let second = sweep(&mut sweeper).await;
    assert_eq!(second.candidates, 2);

    let scans = catalog.scans.lock().unwrap().clone();
    assert_eq!(
        scans[0], None,
        "the first sweep scans from the oldest claim"
    );
    assert!(
        scans[1].is_some(),
        "the second resumes at the store's cursor"
    );
    let third = sweep(&mut sweeper).await;
    assert_eq!((third.candidates, third.verdicts.deleted), (1, 1));
    assert!(third.scan_wrapped, "a short batch reaches the end");
}
