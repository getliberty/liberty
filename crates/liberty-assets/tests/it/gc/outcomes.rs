//! What a sweep reports, and how it stops: every verdict counted, every
//! failure kept, the partial report of a sweep that stopped.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_assets::{BackendKind, BlobKey, GcPolicy, GcStopped, GcSweeper, GcVerdictCounts};

use super::{PAST_GRACE, policy, project, staged, stored, sweep};
use crate::fakes::FakeCatalog;
use crate::fakes::{Call, FakeBlobs};

#[tokio::test]
async fn gc_report_counts_every_outcome() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (blobs, catalog) = (FakeBlobs::file(dir.path()).await, FakeCatalog::default());
    let (p1, p2) = (project("p1"), project("p2"));
    let deleted = stored(&blobs, &catalog, &p1, 1).await;
    let released = stored(&blobs, &catalog, &p1, 2).await;
    let referenced = stored(&blobs, &catalog, &p1, 3).await;
    let renewed = stored(&blobs, &catalog, &p1, 4).await;
    let vanished = stored(&blobs, &catalog, &p1, 5).await;
    let failing = stored(&blobs, &catalog, &p1, 6).await;
    blobs.fail_deletes_of(&BlobKey::blob(&failing));
    let stale = staged(&blobs, dir.path(), Duration::from_hours(48)).await;
    let stuck = staged(&blobs, dir.path(), Duration::from_hours(48)).await;
    blobs.fail_deletes_of(&stuck);
    catalog.advance(PAST_GRACE);
    // p2 claims `released` too, recently.
    catalog
        .state()
        .claim(&p2, released, None, policy().delete_deadline);
    let p = p1.clone();
    catalog.before_release(Box::new(move |state, sha256| match *sha256 {
        sha if sha == referenced => state.add_document(&p, sha),
        sha if sha == renewed => {
            state.claim(&p, sha, None, Duration::from_secs(60));
        }
        sha if sha == vanished => state.drop_claim(&p, sha),
        _ => {}
    }));
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.candidates, 6);
    let v = report.verdicts;
    assert_eq!(
        (
            v.deleted,
            v.released,
            v.referenced,
            v.recently_claimed,
            v.missing
        ),
        (1, 1, 1, 1, 1)
    );
    assert_eq!(report.object_failures.len(), 1);
    assert_eq!(report.staging_deleted, 1);
    assert_eq!(report.staging_failures.len(), 1);
    assert_eq!(report.staging_failures[0].key, stuck);
    assert_eq!(report.failures(), 2);
    assert!(report.scan_wrapped);
    assert!(!blobs.exists(&BlobKey::blob(&deleted)).await);
    assert!(blobs.exists(&BlobKey::blob(&released)).await);
    assert!(!blobs.exists(&stale).await);
    assert!(blobs.exists(&stuck).await);
}

#[tokio::test]
async fn a_catalog_failure_stops_the_sweep_with_its_partial_report() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let first = stored(&blobs, &catalog, &p, 1).await;
    let second = stored(&blobs, &catalog, &p, 2).await;
    let third = stored(&blobs, &catalog, &p, 3).await;
    catalog.state().fail_release_of = Some(second);
    catalog.advance(PAST_GRACE);
    let error = GcSweeper::new(blobs.clone(), catalog.clone(), policy())
        .sweep()
        .await
        .expect_err("the catalog failed");
    assert!(matches!(error.cause, GcStopped::Catalog(_)), "{error}");
    assert_eq!(error.partial.candidates, 1);
    assert_eq!(error.partial.verdicts.deleted, 1);
    assert!(error.partial.object_failures.is_empty());
    assert!(!blobs.exists(&BlobKey::blob(&first)).await);
    for kept in [second, third] {
        assert!(blobs.exists(&BlobKey::blob(&kept)).await);
    }
}

#[tokio::test]
async fn a_staging_listing_failure_stops_the_sweep() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(PAST_GRACE);
    blobs.fail(Call::StagingList);
    let error = GcSweeper::new(blobs.clone(), catalog.clone(), policy())
        .sweep()
        .await
        .expect_err("the listing failed");
    assert!(matches!(error.cause, GcStopped::StagingList(_)), "{error}");
    assert_eq!(
        error.partial.verdicts.deleted, 1,
        "the blobs were collected first"
    );
}

#[tokio::test]
async fn a_store_that_keeps_failing_stops_the_sweep() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    for n in 1..=5 {
        stored(&blobs, &catalog, &p, n).await;
    }
    catalog.advance(PAST_GRACE);
    blobs.faults().every_delete = Some(BackendKind::Unavailable);
    let policy = GcPolicy {
        store_down_after: NonZeroU32::new(2).unwrap(),
        ..policy()
    };
    let error = GcSweeper::new(blobs.clone(), catalog.clone(), policy)
        .sweep()
        .await
        .expect_err("the store is down");
    assert!(
        matches!(
            error.cause,
            GcStopped::BlobStoreUnavailable { consecutive: 2 }
        ),
        "{error}"
    );
    assert_eq!(error.partial.candidates, 2);
    assert_eq!(error.partial.object_failures.len(), 2);
    assert_eq!(error.partial.verdicts, GcVerdictCounts::default());
}
