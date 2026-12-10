//! The candidate scan: resumed across sweeps by the catalog's cursor,
//! wrapped at the end, and shared by two nodes without double deletes.

use std::sync::Arc;

use liberty_assets::{BlobKey, GcSweeper};
use tokio::sync::Barrier;

use super::{PAST_GRACE, policy, policy_with_batch, project, stored, sweep};
use crate::fakes::FakeBlobs;
use crate::fakes::FakeCatalog;

#[tokio::test]
async fn two_sweepers_on_two_nodes_never_double_delete() {
    let blobs = FakeBlobs::memory().await;
    let catalog = FakeCatalog::with_scan_barrier(Arc::new(Barrier::new(2)));
    let p = project("p1");
    let mut orphans = Vec::new();
    for n in 1..=5 {
        orphans.push(stored(&blobs, &catalog, &p, n).await);
    }
    catalog.advance(PAST_GRACE);
    let mut node_a = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    let mut node_b = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    // Both scan (and see all five) before either releases.
    let (a, b) = tokio::join!(sweep(&mut node_a), sweep(&mut node_b));
    assert_eq!((a.candidates, b.candidates), (5, 5));
    assert_eq!(a.verdicts.deleted + b.verdicts.deleted, 5);
    assert_eq!(a.verdicts.missing + b.verdicts.missing, 5);
    for sha256 in &orphans {
        assert_eq!(blobs.deletes_of(&BlobKey::blob(sha256)), 1);
    }
}

#[tokio::test]
async fn a_full_batch_resumes_where_the_last_sweep_stopped() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let mut shas = Vec::new();
    for n in 1..=5 {
        shas.push(stored(&blobs, &catalog, &p, n).await);
    }
    // Every claim is referenced: a scan from the start would re-read the
    // same claims, were they not renewed; resuming reads the next ones.
    for sha256 in &shas {
        catalog.state().add_document(&p, *sha256);
    }
    catalog.advance(PAST_GRACE);
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog.clone(), policy_with_batch(2));
    let first = sweep(&mut sweeper).await;
    assert!(!first.scan_wrapped);
    sweep(&mut sweeper).await;
    let scans = catalog.state().scans.clone();
    assert_eq!(
        scans[0], None,
        "the first sweep scans from the oldest claim"
    );
    let resumed = scans[1].as_ref().expect("the second sweep resumes");
    assert_eq!(
        resumed.sha256(),
        shas[1],
        "after the last claim the first read"
    );
}

#[tokio::test]
async fn the_scan_wraps_after_the_last_claim() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    for n in 1..=3 {
        let sha256 = stored(&blobs, &catalog, &p, n).await;
        catalog.state().add_document(&p, sha256);
    }
    catalog.advance(PAST_GRACE);
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog.clone(), policy_with_batch(2));
    let wrapped: Vec<bool> = [
        sweep(&mut sweeper).await,
        sweep(&mut sweeper).await,
        sweep(&mut sweeper).await,
    ]
    .iter()
    .map(|report| report.scan_wrapped)
    .collect();
    assert_eq!(wrapped, [false, true, true]);
    let scans = catalog.state().scans.clone();
    assert!(scans[1].is_some(), "the second sweep resumed");
    assert_eq!(
        scans[2], None,
        "the third starts over from the oldest claim"
    );
}
