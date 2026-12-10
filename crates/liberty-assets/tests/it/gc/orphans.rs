//! Derivatives whose source is gone: written after the GC deleted their
//! source (a late background cache write), they are deleted by a later
//! sweep; derivatives of a stored source are kept.

use liberty_assets::{BlobKey, BlobStore as _, GcStopped, GcSweeper};
use liberty_core::Sha256Hex;

use super::{PAST_GRACE, policy, project, stored, sweep};
use crate::fakes::{Call, FakeBlobs, FakeCatalog};

fn output(n: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([n; 32])
}

#[tokio::test]
async fn a_derivative_written_after_its_source_was_collected_is_deleted() {
    let (blobs, catalog) = (FakeBlobs::memory().await, FakeCatalog::default());
    let p = project("p1");
    let gone = stored(&blobs, &catalog, &p, 1).await;
    let kept = stored(&blobs, &catalog, &p, 2).await;
    catalog.state().add_document(&p, kept);
    catalog.advance(PAST_GRACE);
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    assert_eq!(sweep(&mut sweeper).await.verdicts.deleted, 1);
    // A render that read the source before the mark finishes its
    // background write after the delete.
    let late = BlobKey::derived(&gone, &output(9));
    blobs.put_bytes(&late).await;
    let live = BlobKey::derived(&kept, &output(9));
    blobs.put_bytes(&live).await;
    let dry = sweeper.dry_run().await.expect("dry run");
    assert_eq!(dry.orphans, [gone]);
    let report = sweep(&mut sweeper).await;
    assert_eq!(report.orphans_deleted, 1);
    assert!(report.orphan_failures.is_empty());
    assert!(!blobs.exists(&late).await, "the orphan is deleted");
    assert!(
        blobs.exists(&live).await,
        "a stored source keeps its derivatives"
    );
    assert!(
        blobs
            .contains(&BlobKey::blob(&kept))
            .await
            .expect("contains")
    );
}

#[tokio::test]
async fn a_dry_run_names_the_source_it_could_not_check() {
    let (blobs, catalog) = (FakeBlobs::memory().await, FakeCatalog::default());
    let source = output(7);
    blobs
        .put_bytes(&BlobKey::derived(&source, &output(9)))
        .await;
    blobs.fail(Call::Contains);
    let sweeper = GcSweeper::new(blobs, catalog, policy());
    let stopped = sweeper.dry_run().await.expect_err("the check fails");
    let GcStopped::OrphanCheck { sha256, .. } = stopped else {
        panic!("not an orphan check: {stopped:?}");
    };
    assert_eq!(sha256, source);
}
