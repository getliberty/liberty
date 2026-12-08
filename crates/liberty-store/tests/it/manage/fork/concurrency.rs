//! Concurrency and mirror-state guard tests for dataset forks (HIGH #2, MEDIUM #4).

use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope};
use liberty_store::{
    DatasetChange, ForkDataset, ManageCatalog, MirrorConfigRow, NewDataset, StoreError,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{scope, store};
use crate::manage::tenancy::{instance, issuer, world};

async fn wait_for_row_lock_waiter(pool: &PgPool) {
    for _ in 0..80 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database()
               AND wait_event_type = 'Lock'
               AND state = 'active'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("expected fork_dataset to wait on source FOR SHARE row lock");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_serializes_with_concurrent_edit_and_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "prod".parse().unwrap();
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

    // 1. Concurrent edit_dataset flips ACL from public -> private; fork must wait and inherit private.
    let mut edit_tx = store.manage().begin().await.unwrap();
    ManageCatalog::edit_dataset(
        &mut edit_tx,
        &all,
        &src,
        DatasetChange {
            acl: Some(AclMode::Private),
            description: None,
        },
    )
    .await
    .unwrap();

    let store_f = store.clone();
    let all_f = all.clone();
    let proj_f = w.a1.clone();
    let src_f = src_name.clone();
    let fork_task = tokio::spawn(async move {
        let tgt: DatasetName = "after-edit".parse().unwrap();
        let mut ftx = store_f.manage().begin().await.unwrap();
        let res = ManageCatalog::fork_dataset(
            &mut ftx,
            &all_f,
            &ForkDataset {
                project: &proj_f,
                source: &src_f,
                target: &tgt,
                acl: None,
                description: None,
                at: None,
                created_by: "u1",
            },
        )
        .await;
        if res.is_ok() {
            ftx.commit().await.unwrap();
        }
        res
    });
    wait_for_row_lock_waiter(&raw).await;
    edit_tx.commit().await.unwrap();
    let forked = fork_task.await.unwrap().unwrap();
    assert_eq!(forked.dataset.acl_mode, AclMode::Private);

    // 2. Concurrent delete_dataset tombstones source; fork must wait and return DatasetNotFound.
    let mut del_tx = store.manage().begin().await.unwrap();
    ManageCatalog::delete_dataset(&mut del_tx, &all, &src)
        .await
        .unwrap();

    let store_f = store.clone();
    let all_f = all.clone();
    let proj_f = w.a1.clone();
    let src_f = src_name.clone();
    let fork_del = tokio::spawn(async move {
        let tgt: DatasetName = "after-delete".parse().unwrap();
        let mut ftx = store_f.manage().begin().await.unwrap();
        ManageCatalog::fork_dataset(
            &mut ftx,
            &all_f,
            &ForkDataset {
                project: &proj_f,
                source: &src_f,
                target: &tgt,
                acl: None,
                description: None,
                at: None,
                created_by: "u1",
            },
        )
        .await
    });
    wait_for_row_lock_waiter(&raw).await;
    del_tx.commit().await.unwrap();
    let res = fork_del.await.unwrap();
    assert!(
        matches!(res, Err(StoreError::DatasetNotFound(_))),
        "{res:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_refuses_bootstrapping_and_failed_mirrors_but_allows_streaming_and_paused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "replica".parse().unwrap();
    let src = scope(w.a1.as_ref(), "replica");

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&src, AclMode::Public, "u1"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let handle = store.dataset(&src).await.unwrap();
    store
        .start_mirror_bootstrap(
            &handle,
            &MirrorConfigRow {
                source_url: "https://upstream.example.test".to_owned(),
                source_dataset: "production".to_owned(),
                api_version: "v2025-02-19".to_owned(),
            },
            false,
        )
        .await
        .unwrap();

    // Bootstrapping mirror must be refused.
    let mut tx = store.manage().begin().await.unwrap();
    let boot_err = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"from-boot".parse().unwrap(),
            acl: None,
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(boot_err, Err(StoreError::ReadOnlyMirrorReplica(_))),
        "bootstrapping mirror must not be forkable: {boot_err:?}"
    );
    tx.rollback().await.unwrap();

    // Failed mirror must be refused.
    sqlx::query("UPDATE public.mirror_state SET state = 'failed' WHERE dataset_id = $1")
        .bind(handle.id)
        .execute(&raw)
        .await
        .unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let fail_err = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &"from-failed".parse().unwrap(),
            acl: None,
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await;
    assert!(
        matches!(fail_err, Err(StoreError::ReadOnlyMirrorReplica(_))),
        "failed mirror must not be forkable: {fail_err:?}"
    );
    tx.rollback().await.unwrap();

    // Streaming and paused mirrors must succeed and produce writable non-mirrored targets.
    for (state, tgt) in [("streaming", "from-streaming"), ("paused", "from-paused")] {
        sqlx::query("UPDATE public.mirror_state SET state = $2 WHERE dataset_id = $1")
            .bind(handle.id)
            .bind(state)
            .execute(&raw)
            .await
            .unwrap();
        let tgt_name: DatasetName = tgt.parse().unwrap();
        let mut tx = store.manage().begin().await.unwrap();
        let forked = ManageCatalog::fork_dataset(
            &mut tx,
            &all,
            &ForkDataset {
                project: &w.a1,
                source: &src_name,
                target: &tgt_name,
                acl: None,
                description: None,
                at: None,
                created_by: "u1",
            },
        )
        .await
        .unwrap();
        assert_eq!(forked.dataset.name, tgt_name);
        let target_mirror = ManageCatalog::mirror_state(
            &mut tx,
            &all,
            &DatasetScope {
                project: w.a1.clone(),
                dataset: tgt_name.clone(),
            },
        )
        .await
        .unwrap();
        assert!(target_mirror.is_none());
        tx.commit().await.unwrap();
    }
}
