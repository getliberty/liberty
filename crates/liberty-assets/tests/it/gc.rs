//! The blob sweeper ([`GcSweeper`]) on a protocol-faithful fake catalog
//! and real blob stores (M4 Task A11): what it deletes and keeps here;
//! its report and failures in `outcomes`, the candidate scan and two
//! nodes in `scan`, staging in `staging`, time in `schedule`; and over
//! the PostgreSQL catalog adapter in `store`.

mod orphans;
mod outcomes;
mod scan;
mod schedule;
mod staging;
mod store;

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use liberty_assets::{
    BlobClaim, BlobKey, BlobPrefix, BlobStore as _, GcPolicy, GcReport, GcSweeper, StagedBlob,
};
use liberty_core::{GcBatch, Limits, ProjectId, Sha256Hex};

use crate::fakes::FakeBlobs;
use crate::fakes::FakeCatalog;

const DAY: Duration = Duration::from_hours(24);

/// Past the default grace period (seven days).
const PAST_GRACE: Duration = Duration::from_hours(8 * 24);

fn policy() -> GcPolicy {
    GcPolicy::from_limits(
        &Limits::DEFAULT
            .check()
            .expect("the default limits hold together"),
    )
}

/// The default policy with batches of `size`.
fn policy_with_batch(size: u32) -> GcPolicy {
    let size = NonZeroU32::new(size).expect("non-zero batch");
    GcPolicy {
        batch: GcBatch::new(size),
        ..policy()
    }
}

fn project(name: &str) -> ProjectId {
    name.parse().expect("project id")
}

fn sha(n: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([n; 32])
}

/// Uploads blob `n` with one derivative for `p`, as an upload does:
/// claim, put, `mark_stored`; one second after the previous claim, so
/// claims scan in the order they were made.
async fn stored(blobs: &FakeBlobs, catalog: &FakeCatalog, p: &ProjectId, n: u8) -> Sha256Hex {
    let sha256 = sha(n);
    blobs.put_bytes(&BlobKey::blob(&sha256)).await;
    blobs.put_bytes(&BlobKey::derived(&sha256, &sha(200))).await;
    catalog.advance(Duration::from_secs(1));
    let mut state = catalog.state();
    let deadline = policy().delete_deadline;
    assert_eq!(state.claim(p, sha256, None, deadline), BlobClaim::New);
    assert!(state.mark_stored(p, &sha256), "the upload marks its bytes");
    sha256
}

/// Stages an upload in `blobs` (a filesystem store in `dir`) and sets its
/// file's time `age` back. Neither promoted nor discarded: its process
/// "died".
async fn staged(blobs: &FakeBlobs, dir: &std::path::Path, age: Duration) -> BlobKey {
    let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"partial"))]);
    let staged = StagedBlob::write(blobs, Box::pin(body), 1 << 20)
        .await
        .expect("staged");
    let key = staged.key().clone();
    let file = std::fs::File::options()
        .write(true)
        .open(dir.join(key.as_str()))
        .expect("staging file");
    file.set_modified(SystemTime::now() - age)
        .expect("set mtime");
    drop(staged);
    key
}

/// One sweep that must run to its end.
async fn sweep(sweeper: &mut GcSweeper<FakeBlobs, FakeCatalog>) -> GcReport {
    sweeper.sweep().await.expect("sweep")
}

#[tokio::test]
async fn orphan_blob_without_document_is_deleted_after_grace() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(PAST_GRACE);
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.verdicts.deleted, 1);
    assert!(!blobs.exists(&BlobKey::blob(&sha256)).await);
    assert!(!catalog.has_row(&sha256));
}

#[tokio::test]
async fn blob_younger_than_grace_is_kept() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(DAY);
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.candidates, 0);
    assert!(blobs.exists(&BlobKey::blob(&sha256)).await);
    assert!(catalog.has_row(&sha256));
}

#[tokio::test]
async fn blob_with_document_in_any_dataset_is_kept() {
    let (blobs, catalog) = (FakeBlobs::memory().await, FakeCatalog::default());
    let (p1, p2) = (project("p1"), project("p2"));
    let named = stored(&blobs, &catalog, &p1, 1).await;
    catalog.state().add_document(&p1, named);
    // Named only once the scan has listed it: the release re-checks.
    let late = stored(&blobs, &catalog, &p2, 2).await;
    let p2_hook = p2.clone();
    catalog.before_release(Box::new(move |state, sha256| {
        if *sha256 == late {
            state.add_document(&p2_hook, late);
        }
    }));
    catalog.advance(PAST_GRACE);
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.verdicts.referenced, 1);
    assert_eq!(report.verdicts.deleted, 0);
    for sha256 in [named, late] {
        assert!(blobs.exists(&BlobKey::blob(&sha256)).await);
    }
}

#[tokio::test]
async fn gc_never_deletes_a_blob_claimed_during_the_sweep() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(PAST_GRACE);
    // An upload of the same bytes claims the blob between the scan and the
    // release.
    let uploader = p.clone();
    catalog.before_release(Box::new(move |state, sha256| {
        let claim = state.claim(&uploader, *sha256, None, Duration::from_secs(60));
        assert_eq!(claim, BlobClaim::Existing);
    }));
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.candidates, 1);
    assert_eq!(report.verdicts.recently_claimed, 1);
    assert_eq!(blobs.deletes_of(&BlobKey::blob(&sha256)), 0);
    assert!(blobs.exists(&BlobKey::blob(&sha256)).await);
}

#[tokio::test]
async fn a_claim_during_the_object_delete_answers_deleting_and_the_upload_retries() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(PAST_GRACE);
    let answered = Arc::new(Mutex::new(Vec::new()));
    let (uploader, seen) = (p.clone(), Arc::clone(&answered));
    catalog.after_mark(Box::new(move |state, sha256| {
        let claim = state.claim(&uploader, *sha256, None, policy().delete_deadline);
        seen.lock().expect("lock").push(claim);
    }));
    let report = sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert_eq!(report.verdicts.deleted, 1);
    assert_eq!(*answered.lock().expect("lock"), [BlobClaim::Deleting]);
    // The upload retries: a fresh, unstored row; it puts and marks.
    let mut state = catalog.state();
    assert_eq!(
        state.claim(&p, sha256, None, policy().delete_deadline),
        BlobClaim::New
    );
    assert!(state.mark_stored(&p, &sha256));
}

#[tokio::test]
async fn derivatives_are_deleted_with_their_source() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let orphan = stored(&blobs, &catalog, &p, 1).await;
    let kept = stored(&blobs, &catalog, &p, 2).await;
    catalog.state().add_document(&p, kept);
    catalog.advance(PAST_GRACE);
    sweep(&mut GcSweeper::new(
        blobs.clone(),
        catalog.clone(),
        policy(),
    ))
    .await;
    assert!(!blobs.exists(&BlobKey::derived(&orphan, &sha(200))).await);
    assert!(blobs.exists(&BlobKey::derived(&kept, &sha(200))).await);
    let left = blobs.delete_prefix(&BlobPrefix::derived_of(&orphan)).await;
    assert_eq!(left.expect("list"), 0);
}

#[tokio::test]
async fn failed_object_delete_keeps_row_and_reports() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    blobs.fail_deletes_of(&BlobKey::blob(&sha256));
    catalog.advance(PAST_GRACE);
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog.clone(), policy());
    let report = sweep(&mut sweeper).await;
    assert_eq!(report.object_failures.len(), 1);
    assert_eq!(report.object_failures[0].sha256, sha256);
    assert_eq!(report.verdicts.deleted, 0);
    assert!(
        catalog.is_marked(&sha256),
        "the row stays, marked for deletion"
    );
    assert!(blobs.exists(&BlobKey::blob(&sha256)).await);
    // Once the mark is abandoned, a later sweep finishes the deletion.
    blobs.heal();
    catalog.advance(policy().delete_deadline * 3);
    let report = sweep(&mut sweeper).await;
    assert_eq!((report.abandoned, report.verdicts.deleted), (1, 1));
    assert!(!catalog.has_row(&sha256));
    assert!(!blobs.exists(&BlobKey::blob(&sha256)).await);
}

#[tokio::test]
async fn dry_run_deletes_nothing() {
    let (blobs, catalog, p) = (
        FakeBlobs::memory().await,
        FakeCatalog::default(),
        project("p1"),
    );
    let sha256 = stored(&blobs, &catalog, &p, 1).await;
    catalog.advance(PAST_GRACE);
    let plan = GcSweeper::new(blobs.clone(), catalog.clone(), policy())
        .dry_run()
        .await
        .expect("dry run");
    assert_eq!(plan.unreferenced.len(), 1);
    assert_eq!(plan.unreferenced[0].sha256, sha256);
    assert!(blobs.exists(&BlobKey::blob(&sha256)).await);
    assert!(catalog.has_row(&sha256));
}
