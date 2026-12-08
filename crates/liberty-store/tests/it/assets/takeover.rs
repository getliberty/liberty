//! Claims of a blob whose deletion was abandoned: a mark older than twice
//! the delete deadline is taken over by the claim (`New`), a fresh one
//! still answers `Deleting`, and the abandoned sweep can no longer delete
//! the row.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use liberty_core::{AclMode, Sha256Hex};

use liberty_store::{AssetBlobs, AssetPresence, BlobClaim, BlobGcVerdict, GcObjectsError};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::oneshot;

use super::claim::{hold_blob_lock, wait_for_advisory_waiters};
use super::gc::{STALE_MARGIN, age_marks, blob_state, p1_claim};
use super::lookup::{
    DEADLINE, GRACE, age_claims, file_blob, image_id, import_image, p1, project_dataset, upload,
};
use crate::fixture::{dataset, store};

/// A sweeper of blob `sha256` that dies in step 2: its future is dropped
/// once it is in its delete (the mark committed), however long getting
/// there took.
pub(super) async fn sweep_dies_in_its_delete(blobs: &AssetBlobs<'_>, sha256: Sha256Hex) {
    let (deleting_tx, deleting) = oneshot::channel();
    let claim = p1_claim(sha256);
    let sweep = blobs.gc_release(&claim, GRACE, DEADLINE, || async move {
        deleting_tx.send(()).unwrap();
        std::future::pending::<Result<(), Infallible>>().await
    });
    tokio::select! {
        finished = sweep => panic!("the sweep finished instead of stalling: {finished:?}"),
        started = deleting => started.unwrap(),
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_fresh_mark_still_answers_deleting(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let p2 = project_dataset(&store, "p2", AclMode::Public)
        .await
        .scope
        .project;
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

    // Within twice the deadline every claim waits, whoever makes it.
    let blob = file_blob(sha256, sha1);
    for project in [p1(), p2] {
        let claim = blobs.claim(&project, &blob, DEADLINE).await.unwrap();
        assert_eq!(claim, BlobClaim::Deleting, "{project}");
    }
    assert_eq!(blob_state(&connect, sha256).await, Some(true));
    import_image(&store, &ds, sha1).await;
    let lookup = blobs.in_dataset(&ds.scope, &image_id(sha1)).await.unwrap();
    assert!(matches!(lookup.presence, AssetPresence::NoBlob));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn deletes_that_keep_failing_do_not_block_reuploads_forever(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    for round in 0..3 {
        let (sha256, sha1) = upload(&store, &p1(), 1).await;
        age_claims(&connect, 30).await;
        let failed = blobs
            .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
                Err::<(), &str>("object store down")
            })
            .await
            .unwrap();
        assert_eq!(failed, Err(GcObjectsError::Failed("object store down")));
        let blob = file_blob(sha256, sha1);
        let claim = blobs.claim(&p1(), &blob, DEADLINE).await.unwrap();
        assert_eq!(claim, BlobClaim::Deleting, "round {round}");

        // The sweeper never comes back: the next upload takes the row.
        age_marks(&mut conn, 2 * DEADLINE + STALE_MARGIN).await;
        let claim = blobs.claim(&p1(), &blob, DEADLINE).await.unwrap();
        assert_eq!(claim, BlobClaim::New, "round {round}");
        assert_eq!(blob_state(&connect, sha256).await, Some(false));
        assert_eq!(blobs.gc_abandoned(DEADLINE, 10).await.unwrap(), []);
        blobs.mark_stored(&p1(), &sha256).await.unwrap();
        assert!(blobs.by_sha1(&p1(), &sha1).await.unwrap().is_some());
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_crashed_sweepers_stale_mark_is_taken_over(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let blobs = store.catalog().asset_blobs();
    sweep_dies_in_its_delete(&blobs, sha256).await;
    let blob = file_blob(sha256, sha1);
    // The claim judges the mark by its own deadline: just short of twice
    // it the mark still holds, just past it the claim takes the row over.
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    let fresh = (2 * DEADLINE).checked_sub(STALE_MARGIN).unwrap();
    age_marks(&mut conn, fresh).await;
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::Deleting
    );
    age_marks(&mut conn, 2 * DEADLINE + STALE_MARGIN).await;
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_old_sweeps_row_delete_misses_a_taken_over_mark(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Step 3 of a sweep stalls (behind a held lock) until its mark is
    // stale; a claim queued before it takes the row over, so the step
    // deletes nothing and the re-uploaded blob survives.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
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
                let blobs = claimer.catalog().asset_blobs();
                blobs.claim(&p1(), &file_blob(sha256, sha1), DEADLINE).await
            }))
            .unwrap();
        wait_for_advisory_waiters(&connect_in, 1).await;
        holder_tx.send(held).unwrap();
        Ok::<(), Infallible>(())
    });
    let releaser = async {
        let mut held = holder.await.unwrap();
        wait_for_advisory_waiters(&connect, 2).await;
        age_marks(&mut held, 2 * DEADLINE + STALE_MARGIN).await;
        sqlx::query("COMMIT").execute(&mut held).await.unwrap();
    };
    let (verdict, ()) = tokio::join!(gc, releaser);
    let taken = claimed.await.unwrap().await.unwrap().unwrap();
    assert_eq!(taken, BlobClaim::New, "the claim took the stale mark over");
    assert_eq!(verdict.unwrap(), Ok(BlobGcVerdict::Missing));
    assert_eq!(blob_state(&connect, sha256).await, Some(false));
}

/// A connection holding blob `sha256`'s row lock in an open transaction:
/// a statement that writes the row (the deletion mark) waits on it until
/// `COMMIT`.
async fn hold_blob_row(connect: &PgConnectOptions, sha256: &Sha256Hex) -> sqlx::PgConnection {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
    sqlx::query("SELECT 1 FROM asset_blobs WHERE sha256 = $1 FOR UPDATE")
        .bind(sha256.as_bytes().as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
    conn
}

/// Waits until a backend of this database waits on a row lock.
async fn wait_for_row_lock_waiter(connect: &PgConnectOptions) {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database()
               AND wait_event_type = 'Lock' AND wait_event = 'transactionid'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::task::yield_now().await;
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_sweep_stalled_between_its_mark_and_the_delete_does_not_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // The deadline runs from the mark, not from the delete's start: a
    // sweep whose marking statement stalls past it (here on a held row
    // lock; in production a slow commit or a paused process) gives up
    // without calling its deleter, because by then a claim may already
    // have taken the mark over. The deadline is 1 µs, so by the time the
    // test has seen the sweep waiting it has passed: no clock sleeps.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, _) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let deadline = Duration::from_micros(1);
    let claim = p1_claim(sha256);
    let calls = AtomicUsize::new(0);
    let deleter = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok::<(), Infallible>(())
    };
    let blobs = store.catalog().asset_blobs();

    let mut held = hold_blob_row(&connect, &sha256).await;
    let release = async {
        wait_for_row_lock_waiter(&connect).await;
        sqlx::query("COMMIT").execute(&mut held).await.unwrap();
    };
    let (swept, ()) = tokio::join!(blobs.gc_release(&claim, GRACE, deadline, deleter), release);
    assert_eq!(swept.unwrap(), Err(GcObjectsError::TimedOut));
    assert_eq!(
        blob_state(&connect, sha256).await,
        Some(true),
        "still marked"
    );

    // `gc_resume` measures from its re-mark the same way.
    let mut held = hold_blob_row(&connect, &sha256).await;
    let release = async {
        wait_for_row_lock_waiter(&connect).await;
        sqlx::query("COMMIT").execute(&mut held).await.unwrap();
    };
    let (resumed, ()) = tokio::join!(blobs.gc_resume(&sha256, deadline, deleter), release);
    assert_eq!(resumed.unwrap(), Err(GcObjectsError::TimedOut));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a stalled sweep deleted objects"
    );
}
