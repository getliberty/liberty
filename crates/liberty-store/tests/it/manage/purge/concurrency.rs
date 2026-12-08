//! Multi-node concurrency for tombstoned-dataset purge.

use liberty_store::Store;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::tenancy::issuer;
use super::harness::{opts, setup_project_and_dataset, tombstone};
use crate::fixture::{body, doc, source, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_purge_workers_drain_multiple_tombstones(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let mut scopes = Vec::new();
    for name in ["d1", "d2", "d3"] {
        let (_, ds_scope, handle) = setup_project_and_dataset(&store, "p1", name).await;
        store
            .import(
                &handle,
                source(vec![
                    doc("a", r#","v":1"#),
                    doc("b", r#","v":2"#),
                    doc("c", r#","v":3"#),
                ]),
                "u1",
            )
            .await
            .unwrap();
        scopes.push(ds_scope);
    }
    for ds_scope in &scopes {
        tombstone(&store, &issuer, ds_scope).await;
    }

    let drain = |s: Store| async move {
        let mut removed = 0_u64;
        for _ in 0..100 {
            let report = s.purge_deleted_datasets_once(opts(2)).await.unwrap();
            removed += report.datasets_removed;
            if !report.more_work {
                break;
            }
        }
        removed
    };
    let (r1, r2) = tokio::join!(drain(store.clone()), drain(store.clone()));
    let r3 = drain(store.clone()).await;
    assert_eq!(r1 + r2 + r3, 3);

    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM datasets WHERE deleted_at IS NOT NULL")
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(left, 0);
}

/// Pause between candidate discovery and the locked DELETE. A sibling can
/// acquire a reference to the existing blob without refreshing its claim.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_rechecks_the_live_sibling_after_waiting_for_a_blob(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::harness::{age_claims, import_image, upload_blob};
    use crate::assets::{hold_blob_lock, wait_for_advisory_waiters};

    let store = store(pool, &connect);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let (project, scope, gone) = setup_project_and_dataset(&store, "p1", "gone").await;
    let (_, sibling, kept) = setup_project_and_dataset(&store, "p1", "kept").await;
    let (sha256, sha1) = upload_blob(&store, &project, 42).await;
    import_image(&store, &gone, sha1).await;
    age_claims(&raw, 30).await;
    tombstone(&store, &issuer(&store), &scope).await;

    let mut lock = hold_blob_lock(&connect, &sha256).await;
    let worker = store.clone();
    let pass = tokio::spawn(async move { worker.purge_deleted_datasets_once(opts(1)).await });
    wait_for_advisory_waiters(&connect, 1).await;
    // A file can retain the same bytes as the tombstone's image.
    let id = format!("file-{sha1}-pdf");
    let file = body(&format!(
        r#"{{"_id":"{id}","_type":"sanity.fileAsset","mimeType":"application/pdf"}}"#
    ));
    store.import(&kept, source(vec![file]), "u1").await.unwrap();
    sqlx::query("COMMIT").execute(&mut lock).await.unwrap();
    let rechecked = pass.await.unwrap().unwrap();
    assert_eq!(rechecked.claims_deleted, 0);
    assert_eq!(rechecked.rows_deleted, 0);
    assert!(rechecked.more_work);
    let retry = store.purge_deleted_datasets_once(opts(1)).await.unwrap();
    assert_eq!(retry.claims_deleted, 0);
    let asset = store
        .catalog()
        .asset_blobs()
        .in_dataset(&sibling, &id.parse().unwrap())
        .await
        .unwrap();
    assert!(matches!(
        asset.presence,
        liberty_store::AssetPresence::Stored { .. }
    ));
}
