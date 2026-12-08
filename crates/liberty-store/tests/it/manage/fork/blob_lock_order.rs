//! Regression tests for H1: `purge::release_claims_batch` and
//! `fork::renew_asset_claims` must acquire multi-blob `asset_blobs` locks in
//! the same signed `i32` prefix order (`0x80..=0xFF` before `0x00..=0x7F`) so
//! concurrent dataset purge and dataset fork never hit a `40P01` AB-BA deadlock.

use std::sync::Arc;
use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId, Sha1Hex, Sha256Hex};
use liberty_store::{
    DatasetPurgeOptions, ForkDataset, ManageCatalog, NewBlob, NewDataset, Store, StoreError,
    TenantScope, blob_lock_key,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Barrier;

use super::support::commit_and_sequence;
use crate::fixture::store;
use crate::manage::tenancy::{instance, issuer, world};

async fn seed_shared_blob(
    store: &Store,
    p1: &ProjectId,
    p2: &ProjectId,
    sha256: Sha256Hex,
    sha1: Sha1Hex,
) {
    let blob = NewBlob {
        sha256,
        sha1,
        size: 32,
        probe: None,
    };
    let blobs = store.catalog().asset_blobs();
    blobs
        .claim(p1, &blob, Duration::from_secs(60))
        .await
        .unwrap();
    blobs.mark_stored(p1, &sha256).await.unwrap();
    blobs
        .claim(p2, &blob, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn seed_two_asset_docs(
    store: &Store,
    raw: &PgPool,
    ds: &DatasetScope,
    txn: &str,
    sha1_a: Sha1Hex,
    sha1_b: Sha1Hex,
) {
    let muts = format!(
        r#"[
          {{"create":{{"_id":"image-{sha1_a}-10x10-png","_type":"sanity.imageAsset","path":"images/{}/{}/{sha1_a}-10x10.png","url":"https://cdn.example.test/images/{}/{}/{sha1_a}-10x10.png"}}}},
          {{"create":{{"_id":"image-{sha1_b}-10x10-png","_type":"sanity.imageAsset","path":"images/{}/{}/{sha1_b}-10x10.png","url":"https://cdn.example.test/images/{}/{}/{sha1_b}-10x10.png"}}}}
        ]"#,
        ds.project,
        ds.dataset,
        ds.project,
        ds.dataset,
        ds.project,
        ds.dataset,
        ds.project,
        ds.dataset
    );
    commit_and_sequence(store, raw, ds, txn, &muts).await;
}

async fn wait_for_wait_event(pool: &PgPool, sql: &'static str, label: &str) {
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar(sql).fetch_one(pool).await.unwrap();
        if count > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {label}");
}

async fn run_fork(
    store: Store,
    scope: TenantScope,
    project: ProjectId,
    source: DatasetName,
    target: DatasetName,
) -> Result<u64, StoreError> {
    let mut tx = store.manage().begin().await?;
    let forked = ManageCatalog::fork_dataset(
        &mut tx,
        &scope,
        &ForkDataset {
            project: &project,
            source: &source,
            target: &target,
            acl: None,
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await?;
    tx.commit().await?;
    Ok(forked.assets_linked)
}

async fn reinsert_aged_claims(raw: &PgPool, project: &ProjectId, blobs: &[Sha256Hex]) {
    for sha in blobs {
        sqlx::query(
            "INSERT INTO public.asset_claims (project_id, sha256, last_claimed)
             VALUES ($1, $2, now() - interval '30 days')
             ON CONFLICT (project_id, sha256) DO UPDATE SET last_claimed = EXCLUDED.last_claimed",
        )
        .bind(project.as_str())
        .bind(sha.as_bytes().as_slice())
        .execute(raw)
        .await
        .unwrap();
    }
}

async fn run_deterministic_abba_trap(
    store: &Store,
    raw: &PgPool,
    all: &TenantScope,
    project: &ProjectId,
    source: &DatasetName,
    sha_lo: &Sha256Hex,
) {
    let key_lo = blob_lock_key(sha_lo);
    let mut gate = raw.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(key_lo.class)
        .bind(key_lo.key)
        .execute(&mut *gate)
        .await
        .unwrap();

    let store_p = store.clone();
    let purge_task = tokio::spawn(async move {
        store_p
            .purge_deleted_datasets_once(DatasetPurgeOptions::default())
            .await
    });
    wait_for_wait_event(
        raw,
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND state = 'active'
            AND wait_event_type = 'Lock' AND wait_event = 'advisory'",
        "purge advisory lock wait on sha_lo",
    )
    .await;

    let fork_task = tokio::spawn(run_fork(
        store.clone(),
        all.clone(),
        project.clone(),
        source.clone(),
        "fork-0".parse().unwrap(),
    ));
    wait_for_wait_event(
        raw,
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND state = 'active'
            AND wait_event_type = 'Lock' AND wait_event <> 'advisory'",
        "fork row lock wait on sha_hi",
    )
    .await;

    gate.rollback().await.unwrap();
    let purge_res = purge_task.await.unwrap().expect("purge must not deadlock");
    let fork_res = fork_task.await.unwrap().expect("fork must not deadlock");
    assert_eq!(purge_res.claims_deleted, 2);
    assert_eq!(fork_res, 2);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_and_purge_multi_blob_lock_order_never_deadlocks(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let live_name: DatasetName = "live".parse().unwrap();
    let live = DatasetScope {
        project: w.a1.clone(),
        dataset: live_name.clone(),
    };
    let tomb = DatasetScope {
        project: w.b1.clone(),
        dataset: "tomb".parse().unwrap(),
    };

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(
        &mut tx,
        &all,
        &NewDataset::new(&live, AclMode::Public, "u1"),
    )
    .await
    .unwrap();
    ManageCatalog::create_dataset(
        &mut tx,
        &all,
        &NewDataset::new(&tomb, AclMode::Public, "u1"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let sha_lo: Sha256Hex = "10".repeat(32).parse().unwrap();
    let sha_hi: Sha256Hex = "90".repeat(32).parse().unwrap();
    let sha1_lo: Sha1Hex = "10".repeat(20).parse().unwrap();
    let sha1_hi: Sha1Hex = "90".repeat(20).parse().unwrap();
    assert!(blob_lock_key(&sha_hi).key < blob_lock_key(&sha_lo).key);

    seed_shared_blob(&store, &w.a1, &w.b1, sha_lo, sha1_lo).await;
    seed_shared_blob(&store, &w.a1, &w.b1, sha_hi, sha1_hi).await;
    seed_two_asset_docs(&store, &raw, &live, "tx-live", sha1_lo, sha1_hi).await;
    seed_two_asset_docs(&store, &raw, &tomb, "tx-tomb", sha1_lo, sha1_hi).await;

    let mut tx = store.manage().begin().await.unwrap();
    ManageCatalog::delete_dataset(&mut tx, &all, &tomb)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    reinsert_aged_claims(&raw, &w.b1, &[sha_lo, sha_hi]).await;

    run_deterministic_abba_trap(&store, &raw, &all, &w.a1, &live_name, &sha_lo).await;

    for i in 1..=5 {
        reinsert_aged_claims(&raw, &w.b1, &[sha_lo, sha_hi]).await;
        let barrier = Arc::new(Barrier::new(2));
        let (b1, b2) = (Arc::clone(&barrier), Arc::clone(&barrier));
        let (sp, sf) = (store.clone(), store.clone());
        let (all_f, proj_f, src_f) = (all.clone(), w.a1.clone(), live_name.clone());
        let tgt: DatasetName = format!("fork-{i}").parse().unwrap();
        let (p_res, f_res) = tokio::join!(
            async move {
                b1.wait().await;
                sp.purge_deleted_datasets_once(DatasetPurgeOptions::default())
                    .await
            },
            async move {
                b2.wait().await;
                run_fork(sf, all_f, proj_f, src_f, tgt).await
            },
        );
        assert_eq!(
            p_res.expect("concurrent purge must succeed").claims_deleted,
            2
        );
        assert_eq!(f_res.expect("concurrent fork must succeed"), 2);
    }
}
