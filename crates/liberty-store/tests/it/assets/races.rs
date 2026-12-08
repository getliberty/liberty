//! Claims racing each garbage-collection step, deterministically (a test
//! connection holds the blob's lock; waiters are counted in
//! `pg_stat_activity`), a sweep dropped between its steps, and a stress
//! run whose invariant is: a blob marked stored always has its bytes.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use liberty_core::AclMode;
use liberty_store::{BlobClaim, BlobGcVerdict, GcObjectsError};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::oneshot;

use super::claim::{hold_blob_lock, wait_for_advisory_waiters};
use super::gc::{STALE_MARGIN, age_marks, blob_state, p1_claim};
use super::lookup::{DEADLINE, GRACE, age_claims, file_blob, p1, upload};
use super::takeover::sweep_dies_in_its_delete;
use crate::fixture::{dataset, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_claim_queued_behind_the_release_waits_out_the_object_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;

    // The release (step 1) queues first, the claim behind it.
    let mut holder = hold_blob_lock(&connect, &sha256).await;
    let (entered_tx, entered) = oneshot::channel();
    let (finish, finished) = oneshot::channel::<()>();
    let sweeper = store.clone();
    let gc = tokio::spawn(async move {
        sweeper
            .catalog()
            .asset_blobs()
            .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async move {
                entered_tx.send(()).unwrap();
                finished.await.unwrap();
                Ok::<(), Infallible>(())
            })
            .await
    });
    wait_for_advisory_waiters(&connect, 1).await;
    let claimer = store.clone();
    let claim = tokio::spawn(async move {
        claimer
            .catalog()
            .asset_blobs()
            .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
            .await
    });
    wait_for_advisory_waiters(&connect, 2).await;
    sqlx::query("COMMIT").execute(&mut holder).await.unwrap();

    // Step 2 runs without the lock: the claim gets it and is refused.
    entered.await.unwrap();
    assert_eq!(claim.await.unwrap().unwrap(), BlobClaim::Deleting);
    assert_eq!(blob_state(&connect, sha256).await, Some(true));
    finish.send(()).unwrap();
    assert_eq!(gc.await.unwrap().unwrap(), Ok(BlobGcVerdict::Deleted));
    // After step 3 the upload's retry stores the bytes again.
    let blobs = store.catalog().asset_blobs();
    let retry = blobs
        .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
        .await
        .unwrap();
    assert_eq!(retry, BlobClaim::New);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_claim_before_the_release_keeps_the_blob(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;

    // The claim queues first, the release behind it.
    let mut holder = hold_blob_lock(&connect, &sha256).await;
    let claimer = store.clone();
    let claim = tokio::spawn(async move {
        claimer
            .catalog()
            .asset_blobs()
            .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
            .await
    });
    wait_for_advisory_waiters(&connect, 1).await;
    let sweeper = store.clone();
    let gc = tokio::spawn(async move {
        sweeper
            .catalog()
            .asset_blobs()
            .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
                panic!("a freshly claimed blob's objects were deleted")
            })
            .await
    });
    wait_for_advisory_waiters(&connect, 2).await;
    sqlx::query("COMMIT").execute(&mut holder).await.unwrap();
    assert_eq!(claim.await.unwrap().unwrap(), BlobClaim::Existing);
    assert_eq!(
        gc.await.unwrap().unwrap(),
        Ok::<_, GcObjectsError<Infallible>>(BlobGcVerdict::RecentlyClaimed)
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_claim_racing_the_row_delete_never_stores_into_a_deletion(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;

    // Inside step 2: lock the blob, queue a claim, then let step 3 queue.
    let claimer = store.clone();
    let connect_in = connect.clone();
    let (claimed_tx, claimed) = oneshot::channel();
    let (holder_tx, holder) = oneshot::channel();
    let catalog = store.catalog();
    let blobs = catalog.asset_blobs();
    let claim = p1_claim(sha256);
    let gc = blobs.gc_release(&claim, GRACE, DEADLINE, || async move {
        let held = hold_blob_lock(&connect_in, &sha256).await;
        claimed_tx
            .send(tokio::spawn(async move {
                claimer
                    .catalog()
                    .asset_blobs()
                    .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
                    .await
            }))
            .unwrap();
        wait_for_advisory_waiters(&connect_in, 1).await;
        holder_tx.send(held).unwrap();
        Ok::<(), Infallible>(())
    });
    let releaser = async {
        let mut held = holder.await.unwrap();
        // Step 3 queues behind the claim, then the lock is released.
        wait_for_advisory_waiters(&connect, 2).await;
        sqlx::query("COMMIT").execute(&mut held).await.unwrap();
    };
    let (verdict, ()) = tokio::join!(gc, releaser);
    let claim = claimed.await.unwrap().await.unwrap().unwrap();
    assert_eq!(
        claim,
        BlobClaim::Deleting,
        "the claim ran during the deletion"
    );
    assert_eq!(verdict.unwrap(), Ok(BlobGcVerdict::Deleted));
    assert_eq!(blob_state(&connect, sha256).await, None);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_sweep_dropped_between_its_steps_is_resumed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let blobs = store.catalog().asset_blobs();

    // A delete that never finishes: the deadline gives up on it.
    let short = Duration::from_millis(50);
    let timed_out = blobs
        .gc_release(&p1_claim(sha256), GRACE, short, || {
            std::future::pending::<Result<(), Infallible>>()
        })
        .await
        .unwrap();
    assert_eq!(timed_out, Err(GcObjectsError::TimedOut));
    assert_eq!(blob_state(&connect, sha256).await, Some(true));

    // A sweeper that dies in step 2 (its future dropped) leaves the mark.
    let (sha256b, _) = upload(&store, &p1(), 2).await;
    age_claims(&connect, 30).await;
    sweep_dies_in_its_delete(&blobs, sha256b).await;
    assert_eq!(blob_state(&connect, sha256b).await, Some(true));

    // Twice the deadline later (the database's clock moved) both are
    // abandoned and resumed.
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    age_marks(&mut conn, 2 * DEADLINE + STALE_MARGIN).await;
    let mut abandoned = blobs.gc_abandoned(DEADLINE, 10).await.unwrap();
    abandoned.sort_unstable_by_key(|sha256| *sha256.as_bytes());
    assert_eq!(abandoned, [sha256, sha256b]);
    for sha256 in abandoned {
        let resumed = blobs
            .gc_resume(&sha256, DEADLINE, || async { Ok::<(), Infallible>(()) })
            .await
            .unwrap();
        assert_eq!(resumed, Ok(BlobGcVerdict::Deleted));
    }
    // Resuming again finds nothing; the next upload stores the bytes.
    let again = blobs
        .gc_resume(&sha256, DEADLINE, || async { Ok::<(), Infallible>(()) })
        .await
        .unwrap();
    assert_eq!(again, Ok(BlobGcVerdict::Missing));
    let claim = blobs
        .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
        .await
        .unwrap();
    assert_eq!(claim, BlobClaim::New);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn uploads_racing_sweeps_never_mark_bytes_a_sweep_deleted(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Per round: an old, unreferenced blob; four uploads (claim, put,
    // mark; retry while it is deleting) race four sweeps. The object
    // store is one flag. At the end the blob is stored for the project,
    // and its bytes are there.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    for round in 0..12_u8 {
        let (sha256, sha1) = upload(&store, &p1(), round).await;
        let present = Arc::new(AtomicBool::new(true));
        age_claims(&connect, 30).await;
        let deletes = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let (uploader, stored) = (store.clone(), Arc::clone(&present));
            tasks.push(tokio::spawn(async move {
                let blobs = uploader.catalog().asset_blobs();
                loop {
                    match blobs
                        .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
                        .await
                        .unwrap()
                    {
                        BlobClaim::New => {
                            stored.store(true, Ordering::SeqCst);
                            blobs.mark_stored(&p1(), &sha256).await.unwrap();
                            return;
                        }
                        BlobClaim::Existing => return,
                        BlobClaim::Deleting => tokio::time::sleep(Duration::from_millis(2)).await,
                        collision @ BlobClaim::Collision { .. } => panic!("{collision:?}"),
                    }
                }
            }));
            let (sweeper, gone) = (store.clone(), Arc::clone(&present));
            let deletes = Arc::clone(&deletes);
            tasks.push(tokio::spawn(async move {
                let verdict = sweeper
                    .catalog()
                    .asset_blobs()
                    .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async move {
                        gone.store(false, Ordering::SeqCst);
                        deletes.fetch_add(1, Ordering::SeqCst);
                        Ok::<(), Infallible>(())
                    })
                    .await
                    .unwrap();
                assert!(verdict.is_ok(), "{verdict:?}");
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let blobs = store.catalog().asset_blobs();
        assert!(deletes.load(Ordering::SeqCst) <= 1, "round {round}");
        assert!(
            blobs.by_sha1(&p1(), &sha1).await.unwrap().is_some(),
            "round {round}"
        );
        assert!(
            present.load(Ordering::SeqCst),
            "round {round}: stored without bytes"
        );
    }
}
