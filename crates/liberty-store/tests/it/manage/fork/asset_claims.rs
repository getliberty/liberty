//! Asset claim resurrection and missing/deleting blob fail-closed tests for
//! time-travel dataset forks (HIGH #3b).

use std::convert::Infallible;
use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, GcGrace, Sha1Hex, Sha256Hex, Timestamp};
use liberty_store::{
    BlobGcVerdict, ForkDataset, ForkPoint, GcClaim, ManageCatalog, NewBlob, NewDataset, StoreError,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::commit_and_sequence;
use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn time_travel_fork_resurrects_released_claim_and_fails_closed_when_blob_gone(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "media".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&src, AclMode::Public, "u1"))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let sha1: Sha1Hex = "1122334455667788990011223344556677889900".parse().unwrap();
    let sha256: Sha256Hex = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        .parse()
        .unwrap();
    let blob = NewBlob {
        sha256,
        sha1,
        size: 64,
        probe: None,
    };
    let blobs = store.catalog().asset_blobs();
    blobs
        .claim(&w.a1, &blob, Duration::from_secs(60))
        .await
        .unwrap();
    blobs.mark_stored(&w.a1, &sha256).await.unwrap();
    // Second project also claims the blob so releasing w.a1's claim leaves asset_blobs alive.
    blobs
        .claim(&w.b1, &blob, Duration::from_secs(60))
        .await
        .unwrap();

    let asset_id = format!("image-{sha1}-10x10-png");
    let create_mut = format!(
        r#"[{{"create":{{"_id":"{asset_id}","_type":"sanity.imageAsset","path":"images/{}/media/{sha1}-10x10.png","url":"https://cdn.example.test/images/{}/media/{sha1}-10x10.png"}}}}]"#,
        w.a1, w.a1
    );
    commit_and_sequence(&store, &raw, &src, "tx-asset-1", &create_mut).await;
    let t1: time::OffsetDateTime =
        sqlx::query_scalar("SELECT committed_at FROM public.txn_index WHERE txn_id = 'tx-asset-1'")
            .fetch_one(&raw)
            .await
            .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    commit_and_sequence(
        &store,
        &raw,
        &src,
        "tx-asset-2",
        &format!(r#"[{{"delete":{{"id":"{asset_id}"}}}}]"#),
    )
    .await;

    // Age and release w.a1's claim via GC (w.b1 keeps the blob alive).
    sqlx::query(
        "UPDATE public.asset_claims SET last_claimed = now() - interval '30 days' WHERE project_id = $1",
    )
    .bind(w.a1.as_str())
    .execute(&raw)
    .await
    .unwrap();
    let verdict = blobs
        .gc_release(
            &GcClaim {
                project: w.a1.clone(),
                sha256,
            },
            GcGrace::DEFAULT,
            Duration::from_secs(60),
            || async { Ok::<(), Infallible>(()) },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(verdict, BlobGcVerdict::Released);

    // 1. Time-travel fork resurrects asset -> must re-insert w.a1's asset_claims row.
    let point = ForkPoint::Time(Timestamp::try_from(t1).unwrap());
    let mut tx = store.manage().begin().await.unwrap();
    let resurrected = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"resurrected".parse().unwrap(),
            acl: None,
            description: None,
            at: Some(&point),
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(resurrected.assets_linked, 1);

    let claim_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.asset_claims WHERE project_id = $1 AND sha256 = $2",
    )
    .bind(w.a1.as_str())
    .bind(sha256.as_bytes().as_slice())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(
        claim_count, 1,
        "resurrected asset must have its project claim re-inserted"
    );

    // 2. If the blob is marked deleting (or deleted), time-travel fork must fail closed.
    sqlx::query(
        "UPDATE public.asset_blobs SET deleting_since = now(), stored_at = NULL WHERE sha256 = $1",
    )
    .bind(sha256.as_bytes().as_slice())
    .execute(&raw)
    .await
    .unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let gone = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"resurrected-gone".parse().unwrap(),
            acl: None,
            description: None,
            at: Some(&point),
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(gone, Err(StoreError::ForkAssetUnavailable(ref missing)) if missing == &asset_id),
        "fork resurrecting a deleting/missing blob must fail closed: {gone:?}"
    );
}
