//! Garbage-collection queries: candidates (an old claim whose project has
//! no asset document naming the blob), the scan's claim renewal and keyset
//! cursor, and the two-phase delete (objects before the row, re-checked
//! under the lock, resumable). Claims racing GC: `races.rs`.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use liberty_core::{AclMode, Sha256Hex};
use liberty_store::{BlobClaim, BlobGcVerdict, GcClaim, GcObjectsError, GcScan};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lookup::{DEADLINE, GRACE, age_claims, import_image, p1, project_dataset, upload};
use crate::fixture::{dataset, scope, store};

/// The claims of a scan, as `(project, n)` pairs where blob `n` has
/// digests `[n; 32]`.
fn claims(scan: &GcScan) -> Vec<(String, u8)> {
    let mut claims: Vec<_> = scan
        .unreferenced
        .iter()
        .map(|claim| (claim.project.to_string(), claim.sha256.as_bytes()[0]))
        .collect();
    claims.sort();
    claims
}

/// `p1`'s claim of blob `sha256`.
pub(super) fn p1_claim(sha256: Sha256Hex) -> GcClaim {
    GcClaim {
        project: p1(),
        sha256,
    }
}

/// Whether blob `sha256` has a row, and whether it is marked for deletion.
pub(super) async fn blob_state(connect: &PgConnectOptions, sha256: Sha256Hex) -> Option<bool> {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::query_scalar("SELECT deleting_since IS NOT NULL FROM asset_blobs WHERE sha256 = $1")
        .bind(sha256.as_bytes().as_slice())
        .fetch_optional(&mut conn)
        .await
        .unwrap()
}

/// How far a test ages a mark past (or short of) twice the deadline: far
/// more than its own statements take, however loaded the machine.
pub(super) const STALE_MARGIN: Duration = Duration::from_secs(30);

/// Moves every deletion mark `age` into the past, on `conn` (which may
/// hold an open transaction): the database's clock moved, not slept on.
pub(super) async fn age_marks(conn: &mut sqlx::PgConnection, age: Duration) {
    sqlx::query("UPDATE asset_blobs SET deleting_since = now() - make_interval(secs => $1)")
        .bind(age.as_secs_f64())
        .execute(conn)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_candidate_needs_old_claim_and_no_document_in_its_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let d2_scope = scope("p1", "d2");
    store
        .catalog()
        .create_dataset(&d2_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let d2 = store.dataset(&d2_scope).await.unwrap();
    let other = project_dataset(&store, "p2", AclMode::Public).await;
    upload(&store, &p1(), 1).await; // no document anywhere
    let (_, live) = upload(&store, &p1(), 2).await; // a document in p1's d2
    import_image(&store, &d2, live).await;
    let (_, foreign) = upload(&store, &p1(), 3).await; // a document only in p2
    import_image(&store, &other, foreign).await;
    age_claims(&connect, 30).await;
    upload(&store, &p1(), 4).await; // claimed just now

    let scan = store
        .catalog()
        .asset_blobs()
        .gc_candidates(GRACE, None, 100)
        .await
        .unwrap();
    assert_eq!(claims(&scan), [("p1".to_owned(), 1), ("p1".to_owned(), 3)]);
    assert_eq!(scan.scanned, 3, "the young claim is not even scanned");
    assert!(scan.next.is_none(), "the scan reached the end");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_candidates_renew_referenced_claims_and_move_past_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    for n in 1..=3 {
        let (_, sha1) = upload(&store, &p1(), n).await;
        import_image(&store, &ds, sha1).await;
    }
    age_claims(&connect, 30).await;
    upload(&store, &p1(), 9).await;
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query(
        "UPDATE asset_claims SET last_claimed = now() - interval '29 days' WHERE sha256 = $1",
    )
    .bind([9_u8; 32].as_slice())
    .execute(&mut conn)
    .await
    .unwrap();

    // A scan of two reads the two oldest (live) claims and renews them.
    let first = blobs.gc_candidates(GRACE, None, 2).await.unwrap();
    assert_eq!((first.scanned, first.unreferenced.len()), (2, 0));
    // The next scan from the start moves past them instead of re-reading.
    let second = blobs.gc_candidates(GRACE, None, 2).await.unwrap();
    assert_eq!(second.scanned, 2);
    assert_eq!(claims(&second), [("p1".to_owned(), 9)]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_scan_resumes_after_blobs_it_cannot_collect(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Six unreferenced blobs, scanned two at a time. The sweeper cannot
    // collect the first four (it backs off them); without a cursor every
    // scan would return the same two, with it the sweep reaches the rest.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    for n in 1..=6 {
        upload(&store, &p1(), n).await;
    }
    age_claims(&connect, 30).await;
    let first = blobs.gc_candidates(GRACE, None, 2).await.unwrap();
    let again = blobs.gc_candidates(GRACE, None, 2).await.unwrap();
    assert_eq!(claims(&first), claims(&again), "no cursor: no progress");

    let mut seen = Vec::new();
    let mut after = None;
    for scans in 1.. {
        // Three full scans and one empty one; more means no progress.
        assert!(scans <= 4, "the sweep does not end: {seen:?}");
        let scan = blobs.gc_candidates(GRACE, after.as_ref(), 2).await.unwrap();
        seen.extend(claims(&scan).into_iter().map(|(_, n)| n));
        match scan.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    seen.sort_unstable();
    assert_eq!(seen, [1, 2, 3, 4, 5, 6]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_release_deletes_the_objects_before_the_row(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, _) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let blobs = store.catalog().asset_blobs();
    let verdict = blobs
        .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
            // Phase 1 committed: marked, unstored, no lock held.
            assert_eq!(blob_state(&connect, sha256).await, Some(true));
            Ok::<(), Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(verdict, Ok(BlobGcVerdict::Deleted));
    assert_eq!(blob_state(&connect, sha256).await, None);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_failed_object_delete_keeps_the_blob_marked_until_resumed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let blobs = store.catalog().asset_blobs();
    let failed = blobs
        .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
            Err::<(), &str>("object store down")
        })
        .await
        .unwrap();
    assert_eq!(failed, Err(GcObjectsError::Failed("object store down")));
    assert_eq!(blob_state(&connect, sha256).await, Some(true));
    // Uploads of these bytes wait until the deletion finishes.
    let blob = super::lookup::file_blob(sha256, sha1);
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::Deleting
    );
    // Not abandoned before twice the deadline has passed ...
    assert_eq!(blobs.gc_abandoned(DEADLINE, 10).await.unwrap(), []);
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    age_marks(&mut conn, 2 * DEADLINE + STALE_MARGIN).await;
    // ... then a sweep resumes it.
    assert_eq!(blobs.gc_abandoned(DEADLINE, 10).await.unwrap(), [sha256]);
    let resumed = blobs
        .gc_resume(&sha256, DEADLINE, || async { Ok::<(), Infallible>(()) })
        .await
        .unwrap();
    assert_eq!(resumed, Ok(BlobGcVerdict::Deleted));
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_release_rechecks_under_the_lock(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let calls = AtomicUsize::new(0);
    let delete = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok::<(), Infallible>(())
    };
    let claim = p1_claim(sha256);

    // Listed, then claimed by an upload before the delete: kept.
    let listed = blobs.gc_candidates(GRACE, None, 10).await.unwrap();
    assert_eq!(listed.unreferenced, std::slice::from_ref(&claim));
    upload(&store, &p1(), 1).await;
    let verdict = blobs
        .gc_release(&claim, GRACE, DEADLINE, delete)
        .await
        .unwrap();
    assert_eq!(verdict, Ok(BlobGcVerdict::RecentlyClaimed));

    // Listed, then a document names it: kept.
    age_claims(&connect, 30).await;
    import_image(&store, &ds, sha1).await;
    let verdict = blobs
        .gc_release(&claim, GRACE, DEADLINE, delete)
        .await
        .unwrap();
    assert_eq!(verdict, Ok(BlobGcVerdict::Referenced));

    // Released by another sweeper first: nothing to do.
    let gone = p1_claim(Sha256Hex::from_bytes([2; 32]));
    let verdict = blobs
        .gc_release(&gone, GRACE, DEADLINE, delete)
        .await
        .unwrap();
    assert_eq!(verdict, Ok(BlobGcVerdict::Missing));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn releasing_one_projects_claim_keeps_the_bytes_for_another(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let p2 = project_dataset(&store, "p2", AclMode::Public)
        .await
        .scope
        .project;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    upload(&store, &p2, 1).await;
    age_claims(&connect, 30).await;
    let blobs = store.catalog().asset_blobs();
    let verdict = blobs
        .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
            panic!("the objects of a blob p2 still claims were deleted")
        })
        .await
        .unwrap();
    assert_eq!(
        verdict,
        Ok::<_, GcObjectsError<Infallible>>(BlobGcVerdict::Released)
    );
    assert!(blobs.by_sha1(&p1(), &sha1).await.unwrap().is_none());
    assert!(blobs.by_sha1(&p2, &sha1).await.unwrap().is_some());
}
