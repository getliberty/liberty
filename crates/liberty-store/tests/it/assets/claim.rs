//! Claiming blobs: New until the bytes are marked stored, renewal under
//! the per-blob lock, SHA-1 collisions, digests that disagree, and
//! concurrent claims of one blob.

use std::time::{Duration, Instant};

use liberty_core::{AclMode, Sha1Hex, Sha256Hex};
use liberty_store::{BlobClaim, StoreError, blob_lock_key};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::lookup::{DEADLINE, age_claims, digests, file_blob, p1, upload};
use crate::fixture::{dataset, store};

/// Waits until `n` backends of this database wait on an advisory lock
/// (the deterministic sync point of the interleaving tests).
pub(crate) async fn wait_for_advisory_waiters(connect: &PgConnectOptions, n: i64) {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    let start = Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database()
               AND wait_event_type = 'Lock' AND wait_event = 'advisory'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{waiting} of {n} advisory-lock waiters after 20 s"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A connection holding blob `sha256`'s lock inside an open transaction;
/// `COMMIT` on it releases the lock.
pub(crate) async fn hold_blob_lock(
    connect: &PgConnectOptions,
    sha256: &Sha256Hex,
) -> sqlx::PgConnection {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    let key = blob_lock_key(sha256);
    sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(key.class)
        .bind(key.key)
        .execute(&mut conn)
        .await
        .unwrap();
    conn
}

/// The project's claim time of `sha256`.
pub(super) async fn claimed_at(
    connect: &PgConnectOptions,
    sha256: &Sha256Hex,
) -> time::OffsetDateTime {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::query_scalar("SELECT last_claimed FROM asset_claims WHERE sha256 = $1")
        .bind(sha256.as_bytes().as_slice())
        .fetch_one(&mut conn)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn claim_new_then_existing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = digests(1);
    let blob = file_blob(sha256, sha1);
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    blobs.mark_stored(&p1(), &sha256).await.unwrap();
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::Existing
    );
    let (other256, other1) = digests(2);
    assert_eq!(
        blobs
            .claim(&p1(), &file_blob(other256, other1), DEADLINE)
            .await
            .unwrap(),
        BlobClaim::New
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_crashed_put_leaves_the_next_claim_at_new(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = digests(1);
    let blob = file_blob(sha256, sha1);
    // The first upload claimed, then its put failed: no `mark_stored`.
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    // The next upload of the same bytes must store them itself.
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    blobs.mark_stored(&p1(), &sha256).await.unwrap();
    assert_eq!(
        blobs.claim(&p1(), &blob, DEADLINE).await.unwrap(),
        BlobClaim::Existing
    );
    // Marking an unclaimed blob is refused, typed.
    let (unknown, _) = digests(9);
    assert!(matches!(
        blobs.mark_stored(&p1(), &unknown).await,
        Err(StoreError::BlobNotClaimed { sha256 }) if sha256 == unknown
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn mark_stored_needs_the_projects_own_claim(pool: PgPoolOptions, connect: PgConnectOptions) {
    // p2's upload claimed and is putting; a stalled upload of p1 (whose
    // claim is gone) must not mark p2's bytes stored before p2's put ends.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let p2 = super::lookup::project_dataset(&store, "p2", AclMode::Public)
        .await
        .scope
        .project;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = digests(1);
    let blob = file_blob(sha256, sha1);
    assert_eq!(
        blobs.claim(&p2, &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    assert!(matches!(
        blobs.mark_stored(&p1(), &sha256).await,
        Err(StoreError::BlobNotClaimed { sha256: s }) if s == sha256
    ));
    assert_eq!(
        blobs.claim(&p2, &blob, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    blobs.mark_stored(&p2, &sha256).await.unwrap();
    assert_eq!(
        blobs.claim(&p2, &blob, DEADLINE).await.unwrap(),
        BlobClaim::Existing
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn claim_same_sha1_other_sha256_is_collision(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    let (forged, _) = digests(9);
    assert_eq!(
        blobs
            .claim(&p1(), &file_blob(forged, sha1), DEADLINE)
            .await
            .unwrap(),
        BlobClaim::Collision {
            existing_sha256: sha256
        }
    );
    let stored = blobs.by_sha1(&p1(), &sha1).await.unwrap().unwrap();
    assert_eq!(stored.sha256, sha256);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn claim_with_digests_of_other_bytes_is_an_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, _) = upload(&store, &p1(), 1).await;
    let wrong = Sha1Hex::from_bytes([7; 20]);
    assert!(matches!(
        store.catalog().asset_blobs().claim(&p1(), &file_blob(sha256, wrong), DEADLINE).await,
        Err(StoreError::BlobDigestMismatch { sha256: s }) if s == sha256
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn claim_updates_last_claimed_under_lock(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, sha1) = upload(&store, &p1(), 1).await;
    age_claims(&connect, 30).await;
    let aged = claimed_at(&connect, &sha256).await;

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
    assert!(!claim.is_finished());
    assert_eq!(claimed_at(&connect, &sha256).await, aged);

    sqlx::query("COMMIT").execute(&mut holder).await.unwrap();
    assert_eq!(claim.await.unwrap().unwrap(), BlobClaim::Existing);
    let renewed = claimed_at(&connect, &sha256).await;
    assert!(renewed > aged, "{renewed} <= {aged}");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_claims_of_one_blob_insert_it_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    for round in 0..10_u8 {
        let (sha256, sha1) = digests(round);
        let claims: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                tokio::spawn(async move {
                    let blobs = store.catalog().asset_blobs();
                    let claim = blobs.claim(&p1(), &file_blob(sha256, sha1), DEADLINE).await;
                    if let Ok(BlobClaim::New) = claim {
                        blobs.mark_stored(&p1(), &sha256).await.unwrap();
                    }
                    claim
                })
            })
            .collect();
        let mut new = 0;
        for claim in claims {
            match claim.await.unwrap().unwrap() {
                BlobClaim::New => new += 1,
                BlobClaim::Existing => {}
                other => panic!("round {round}: {other:?}"),
            }
        }
        // Several uploads may store the bytes (idempotent) until the
        // first marks them stored; at least one did.
        assert!(new >= 1, "round {round}");
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_colliding_claims_store_one_blob(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Eight different blobs with one SHA-1, claimed at once: one row, the
    // other seven are told which blob holds the SHA-1.
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let sha1 = Sha1Hex::from_bytes([1; 20]);
    let claims: Vec<_> = (0..8_u8)
        .map(|n| {
            let store = store.clone();
            tokio::spawn(async move {
                let (sha256, _) = digests(n);
                let blobs = store.catalog().asset_blobs();
                (
                    sha256,
                    blobs.claim(&p1(), &file_blob(sha256, sha1), DEADLINE).await,
                )
            })
        })
        .collect();
    let mut winners = Vec::new();
    let mut named = Vec::new();
    for claim in claims {
        let (sha256, claim) = claim.await.unwrap();
        match claim.unwrap() {
            BlobClaim::New => winners.push(sha256),
            BlobClaim::Collision { existing_sha256 } => named.push(existing_sha256),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(winners.len(), 1);
    assert!(
        named.iter().all(|sha256| *sha256 == winners[0]),
        "{named:?}"
    );
}
