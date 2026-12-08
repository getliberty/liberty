//! EPQ race regression test for `AssetBlobs::gc_release` (HIGH #3a):
//! a concurrent `asset_claims` renewal (such as `fork_dataset` without
//! `LockClass::AssetBlob`) committed while `gc_release` sits between
//! `gc_recheck.sql` and `DELETE FROM asset_claims` must never be deleted.

use std::time::Duration;

use liberty_core::AclMode;
use liberty_store::{BlobGcVerdict, GcObjectsError};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::gc::{blob_state, p1_claim};
use super::lookup::{DEADLINE, GRACE, age_claims, p1, upload};
use crate::fixture::{dataset, store};

async fn wait_for_lock_waiter(connect: &PgConnectOptions) {
    let mut probe = sqlx::PgConnection::connect_with(connect).await.unwrap();
    for _ in 0..80 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database()
               AND wait_event_type = 'Lock'
               AND state = 'active'",
        )
        .fetch_one(&mut probe)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("expected gc_release DELETE to wait on uncommitted asset_claims renewal");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn gc_release_does_not_delete_claim_renewed_via_epq_race(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let (sha256, _) = upload(&store, &p1(), 7).await;
    age_claims(&connect, 30).await;

    // Simulate `fork_dataset`'s `renew_asset_claims` updating `asset_claims` without
    // taking `LockClass::AssetBlob`: `gc_recheck.sql` sees the old committed timestamp,
    // then `DELETE FROM asset_claims` blocks on this row lock until we commit.
    let mut renew_conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("BEGIN").execute(&mut renew_conn).await.unwrap();
    sqlx::query(
        "UPDATE public.asset_claims SET last_claimed = statement_timestamp()
         WHERE project_id = 'p1' AND sha256 = $1",
    )
    .bind(sha256.as_bytes().as_slice())
    .execute(&mut renew_conn)
    .await
    .unwrap();

    let sweeper = store.clone();
    let gc_task = tokio::spawn(async move {
        sweeper
            .catalog()
            .asset_blobs()
            .gc_release(&p1_claim(sha256), GRACE, DEADLINE, || async {
                panic!("gc_release must not delete a blob whose claim was just renewed")
            })
            .await
    });

    wait_for_lock_waiter(&connect).await;
    sqlx::query("COMMIT")
        .execute(&mut renew_conn)
        .await
        .unwrap();

    let verdict = gc_task.await.unwrap().unwrap();
    assert_eq!(
        verdict,
        Ok::<_, GcObjectsError<std::convert::Infallible>>(BlobGcVerdict::RecentlyClaimed),
        "renewed claim must be kept via EPQ guard"
    );
    assert_eq!(blob_state(&connect, sha256).await, Some(false));
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.asset_claims WHERE project_id = 'p1' AND sha256 = $1",
    )
    .bind(sha256.as_bytes().as_slice())
    .fetch_one(&mut renew_conn)
    .await
    .unwrap();
    assert_eq!(
        remaining, 1,
        "renewed asset_claims row must survive gc_release"
    );
}
