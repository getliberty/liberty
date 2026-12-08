//! Addon lifecycle and MVCC concurrency tests (`ManageCatalog::delete_dataset`
//! vs `Catalog::addons`; M5 Task C1 audit round).

use std::time::{Duration, Instant};

use liberty_core::{AclMode, DatasetName, ProjectId};
use liberty_store::{AddonProfile, ManageCatalog, ScopeGrants, StoreError};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, scope, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn deleting_addon_directly_allows_fresh_setup(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addon_scope = scope("p1", "d1-comments");
    store
        .catalog()
        .addons()
        .setup(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();

    // Delete `<ds>-comments` directly while `<ds>` stays live.
    let issuer = store.manage().scope_issuer().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let all = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    ManageCatalog::delete_dataset(&mut tx, &all, &addon_scope)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert!(matches!(
        store.dataset(&addon_scope).await,
        Err(StoreError::DatasetNotFound(ref s)) if s == &addon_scope
    ));
    let p1: ProjectId = "p1".parse().unwrap();
    let after_delete = store.catalog().addons().list_datasets(&p1).await.unwrap();
    assert_eq!(after_delete.len(), 1);
    assert_eq!(after_delete[0].dataset.name.as_str(), "d1");
    assert_eq!(after_delete[0].profile, None);
    assert_eq!(after_delete[0].addon_for, None);

    // Re-running setup on the still-live parent succeeds cleanly.
    let recreated = store
        .catalog()
        .addons()
        .setup(&parent, AddonProfile::Comments, "u2")
        .await
        .unwrap();
    assert_eq!(recreated.name.as_str(), "d1-comments");
    assert_eq!(recreated.acl_mode, AclMode::Private);
    assert_eq!(recreated.created_by, "u2");

    let after_recreate = store.catalog().addons().list_datasets(&p1).await.unwrap();
    assert_eq!(after_recreate.len(), 2);
    assert_eq!(after_recreate[1].dataset.name.as_str(), "d1-comments");
    assert_eq!(after_recreate[1].profile, Some(AddonProfile::Comments));
    assert_eq!(
        after_recreate[1]
            .addon_for
            .as_ref()
            .map(DatasetName::as_str),
        Some("d1")
    );
}

/// Deterministic regression test for the PostgreSQL 18 single-CTE MVCC snapshot
/// race: `delete_dataset` starts while an addon-setup transaction holds
/// `FOR SHARE` on `parent`, the setup transaction inserts `<ds>-comments` +
/// `dataset_addons` and commits, then `delete_dataset` resumes. Statement 2
/// must take a fresh `READ COMMITTED` snapshot and tombstone the newly
/// committed addon so no orphan remains and `list_datasets` never fails.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_setup_and_parent_delete_leaves_no_orphan(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addon_scope = scope("p1", "d1-comments");
    let issuer = store.manage().scope_issuer().unwrap();

    // Resolve the management scope ahead of time so `delete_task` reaches
    // `delete_dataset`'s UPDATE immediately.
    let all = {
        let mut tx = store.manage().begin().await.unwrap();
        let resolved = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        resolved
    };

    // Transaction 1 simulates `Addons::setup` holding `FOR SHARE` on `parent`.
    let mut setup_conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    let mut setup_tx = setup_conn.begin().await.unwrap();
    let locked: i32 =
        sqlx::query_scalar("SELECT dataset_id FROM live_datasets WHERE dataset_id = $1 FOR SHARE")
            .bind(parent.id)
            .fetch_one(&mut *setup_tx)
            .await
            .unwrap();
    assert_eq!(locked, parent.id);

    // Spawn `delete_dataset` on `parent`: it must block on `setup_tx`'s FOR SHARE.
    let store_for_delete = store.clone();
    let parent_scope = parent.scope.clone();
    let scope_for_delete = all.clone();
    let delete_task = tokio::spawn(async move {
        let mut tx = store_for_delete.manage().begin().await.unwrap();
        ManageCatalog::delete_dataset(&mut tx, &scope_for_delete, &parent_scope).await?;
        tx.commit().await?;
        Ok::<(), StoreError>(())
    });

    // Wait until PostgreSQL shows a waiting lock (proving `delete_dataset` is
    // already executing statement 1 with its pre-commit snapshot).
    let mut probe = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let waiting: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted)")
                .fetch_one(&mut probe)
                .await
                .unwrap();
        if waiting {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "delete_dataset did not block on FOR SHARE within 5s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // While `delete_dataset` is blocked, commit the new addon dataset and link.
    let addon_id: i32 = sqlx::query_scalar(
        "INSERT INTO datasets (project_id, name, acl_mode, description, created_by)
         VALUES ('p1', 'd1-comments', 'private', NULL, 'u1')
         RETURNING dataset_id",
    )
    .fetch_one(&mut *setup_tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dataset_addons (dataset_id, profile, addon_for)
         VALUES ($1, 'comments', $2)",
    )
    .bind(addon_id)
    .bind(parent.id)
    .execute(&mut *setup_tx)
    .await
    .unwrap();
    setup_tx.commit().await.unwrap();

    // `delete_dataset` resumes and must tombstone both `parent` and `d1-comments`.
    delete_task.await.unwrap().unwrap();

    assert!(matches!(
        store.dataset(&parent.scope).await,
        Err(StoreError::DatasetNotFound(ref s)) if s == &parent.scope
    ));
    assert!(matches!(
        store.dataset(&addon_scope).await,
        Err(StoreError::DatasetNotFound(ref s)) if s == &addon_scope
    ));
    let p1: ProjectId = "p1".parse().unwrap();
    assert_eq!(
        store.catalog().addons().list_datasets(&p1).await.unwrap(),
        []
    );

    // Also exercise an uncoordinated `tokio::join!` race between `Addons::setup`
    // and `ManageCatalog::delete_dataset` on a fresh dataset `d2`.
    let d2_scope = scope("p1", "d2");
    let d2_addon = scope("p1", "d2-comments");
    store
        .catalog()
        .create_dataset(&d2_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let d2 = store.dataset(&d2_scope).await.unwrap();
    let addons = store.catalog().addons();
    let (setup_res, delete_res) =
        tokio::join!(addons.setup(&d2, AddonProfile::Comments, "u1"), async {
            let mut tx = store.manage().begin().await.unwrap();
            ManageCatalog::delete_dataset(&mut tx, &all, &d2_scope).await?;
            tx.commit().await?;
            Ok::<(), StoreError>(())
        });
    delete_res.unwrap();
    assert!(
        matches!(setup_res, Ok(_) | Err(StoreError::DatasetNotFound(_))),
        "unexpected setup outcome during delete race: {setup_res:?}"
    );
    assert!(matches!(
        store.dataset(&d2_scope).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        store.dataset(&d2_addon).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert_eq!(
        store.catalog().addons().list_datasets(&p1).await.unwrap(),
        []
    );
}
