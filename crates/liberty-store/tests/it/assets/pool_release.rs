//! Regression tests proving [`AssetBlobs::gc_release`] and
//! [`AssetBlobs::gc_resume`] release their primary-pool connection before
//! running external object-store delete I/O (`delete_objects`) and before
//! acquiring the step-3 transaction (no self-deadlock on a 1-connection pool).

use std::convert::Infallible;
use std::time::Duration;

use liberty_core::AclMode;
use liberty_store::{BlobGcVerdict, GcObjectsError, Store};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::gc::{STALE_MARGIN, age_marks, blob_state, p1_claim};
use super::lookup::{DEADLINE, GRACE, age_claims, digests, p1, upload};
use crate::fixture::{dataset, store};

/// A 1-connection pool whose acquire timeout is long enough that a cold
/// connect under heavy load never times out spuriously, while a genuine
/// self-deadlock on the single connection still fails promptly.
fn one_conn_store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    store(
        pool.max_connections(1)
            .acquire_timeout(Duration::from_secs(5)),
        connect,
    )
}

async fn assert_pool_released(store: &Store, caller: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.pool_stats().used != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{caller} held a primary DB connection across object-store delete I/O: {:?}",
            store.pool_stats()
        )
    });
    // Directly prove the single pooled connection can be acquired and used
    // while external object-store delete I/O is in flight.
    store
        .catalog()
        .asset_blobs()
        .by_sha1(&p1(), &digests(99).1)
        .await
        .unwrap_or_else(|error| {
            panic!(
                "{caller} could not acquire the single pooled connection during delete I/O: {error}"
            )
        });
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_release_and_resume_do_not_deadlock_a_single_connection_pool(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Seed schema & dataset with a normal pool first.
    let setup = store(pool.clone(), &connect);
    dataset(&setup, AclMode::Public).await;
    let (sha_release, _) = upload(&setup, &p1(), 1).await;
    let (sha_resume, _) = upload(&setup, &p1(), 2).await;
    age_claims(&connect, 30).await;
    drop(setup);

    let single = one_conn_store(pool, &connect);
    let blobs = single.catalog().asset_blobs();
    // Warm the lazy 1-connection pool before exercising GC so TCP/auth
    // setup is never counted against the test's assertions.
    assert!(
        blobs
            .by_sha1(&p1(), &digests(99).1)
            .await
            .unwrap()
            .is_none()
    );

    // 1. `gc_release` drops the step-1 connection before object delete I/O and step 3.
    let verdict = blobs
        .gc_release(&p1_claim(sha_release), GRACE, DEADLINE, || async {
            assert_pool_released(&single, "gc_release").await;
            Ok::<(), Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(verdict, Ok(BlobGcVerdict::Deleted));
    assert_eq!(blob_state(&connect, sha_release).await, None);

    // 2. Fail step 2 on `sha_resume` so it stays marked, age the mark, then `gc_resume`.
    let failed = blobs
        .gc_release(&p1_claim(sha_resume), GRACE, DEADLINE, || async {
            Err::<(), &str>("transient delete error")
        })
        .await
        .unwrap();
    assert_eq!(
        failed,
        Err(GcObjectsError::Failed("transient delete error"))
    );

    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    age_marks(&mut conn, 2 * DEADLINE + STALE_MARGIN).await;
    drop(conn);

    let resumed = blobs
        .gc_resume(&sha_resume, DEADLINE, || async {
            assert_pool_released(&single, "gc_resume").await;
            Ok::<(), Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(resumed, Ok(BlobGcVerdict::Deleted));
    assert_eq!(blob_state(&connect, sha_resume).await, None);
}
