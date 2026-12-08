//! Asset GC protocol and `gc_grace` safety during tombstoned-dataset purge:
//! - In-flight uploads on sibling live datasets within `gc_grace` are never
//!   harmed by purging another tombstoned dataset in the same project.
//! - Unshared blobs released by purge are marked abandoned (`to_timestamp(0)`),
//!   so `gc_abandoned` reclaims them immediately and an immediate re-upload
//!   receives `BlobClaim::New` without stalling behind `BlobClaim::Deleting`.

use liberty_core::{AclMode, AssetId};
use liberty_store::{AssetPresence, BlobClaim, NewBlob};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::tenancy::issuer;
use super::harness::{
    DEADLINE, age_claims, import_image, opts, setup_project_and_dataset, tombstone, upload_blob,
};
use crate::fixture::{scope, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_preserves_in_flight_sibling_upload_within_gc_grace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let (p1, d1_scope, d1) = setup_project_and_dataset(&store, "p1", "d1").await;
    let (_, d2_scope, d2) = setup_project_and_dataset(&store, "p1", "d2").await;

    // Blob 1: old asset belonging only to `d1` (aged past `gc_grace`).
    let (old_sha256, old_sha1) = upload_blob(&store, &p1, 1).await;
    import_image(&store, &d1, old_sha1).await;
    age_claims(&raw, 30).await;

    // Blob 2: already in `d1`, AND an in-flight upload for live `d2` claims it
    // right BEFORE `d1` is tombstoned (refreshing `last_claimed` within
    // `gc_grace`, before `d2`'s asset document has been committed).
    let (inflight_sha256, inflight_sha1) = upload_blob(&store, &p1, 2).await;
    import_image(&store, &d1, inflight_sha1).await;

    tombstone(&store, &issuer, &d1_scope).await;

    loop {
        let report = store.purge_deleted_datasets_once(opts(2)).await.unwrap();
        if !report.more_work {
            break;
        }
    }

    // Old blob's claim was released and marked abandoned.
    let old_claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM asset_claims WHERE project_id = 'p1' AND sha256 = $1",
    )
    .bind(old_sha256.as_bytes().as_slice())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(old_claims, 0);

    // In-flight sibling upload's claim and `stored_at` stay 100% intact.
    let inflight_claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM asset_claims WHERE project_id = 'p1' AND sha256 = $1",
    )
    .bind(inflight_sha256.as_bytes().as_slice())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(inflight_claims, 1);
    let (stored, deleting): (bool, bool) = sqlx::query_as(
        "SELECT stored_at IS NOT NULL, deleting_since IS NOT NULL FROM asset_blobs WHERE sha256 = $1",
    )
    .bind(inflight_sha256.as_bytes().as_slice())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!((stored, deleting), (true, false));

    // Sibling upload commits its asset document into `d2` and serves cleanly.
    import_image(&store, &d2, inflight_sha1).await;
    let asset_id: AssetId = format!("image-{inflight_sha1}-10x20-png").parse().unwrap();
    let lookup = store
        .catalog()
        .asset_blobs()
        .in_dataset(&d2_scope, &asset_id)
        .await
        .unwrap();
    assert!(matches!(lookup.presence, AssetPresence::Stored { .. }));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purged_unshared_blob_immediately_reclaimable_and_reuploadable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let (p1, d1_scope, d1) = setup_project_and_dataset(&store, "p1", "d1").await;

    let (sha256, sha1) = upload_blob(&store, &p1, 42).await;
    import_image(&store, &d1, sha1).await;
    tombstone(&store, &issuer, &d1_scope).await;

    loop {
        let report = store.purge_deleted_datasets_once(opts(10)).await.unwrap();
        if !report.more_work {
            break;
        }
    }

    // `gc_abandoned` picks up the purged unshared blob immediately without
    // waiting 2 * gc_delete_deadline.
    let abandoned = store
        .catalog()
        .asset_blobs()
        .gc_abandoned(DEADLINE, 10)
        .await
        .unwrap();
    assert_eq!(abandoned, [sha256]);

    // An immediate re-upload receives `BlobClaim::New` (not `Deleting`!).
    let d2_scope = scope("p1", "d2");
    store
        .catalog()
        .create_dataset(&d2_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let blob = NewBlob {
        sha256,
        sha1,
        size: 1234,
        probe: None,
    };
    let claim = store
        .catalog()
        .asset_blobs()
        .claim(&p1, &blob, DEADLINE)
        .await
        .unwrap();
    assert_eq!(claim, BlobClaim::New);
    store
        .catalog()
        .asset_blobs()
        .mark_stored(&p1, &sha256)
        .await
        .unwrap();
}

/// Ordinary GC retains a tombstone until purge drains its documents.
/// Only a live sibling's asset, never a lookalike or another project's
/// document, should prevent purge from releasing the tombstone's claim.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_releases_only_the_tombstoned_projects_claim(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::harness::commit_create;

    let store = store(pool, &connect);
    let raw = PgPool::connect_with(connect).await.unwrap();
    let (p1, scope, gone) = setup_project_and_dataset(&store, "p1", "gone").await;
    let (_, live, sibling) = setup_project_and_dataset(&store, "p1", "sibling").await;
    let (p2, _, other) = setup_project_and_dataset(&store, "p2", "other").await;
    let (sha256, sha1) = upload_blob(&store, &p1, 23).await;
    upload_blob(&store, &p2, 23).await;
    import_image(&store, &gone, sha1).await;
    import_image(&store, &other, sha1).await;
    let id = format!("file-{sha1}-pdf");
    commit_create(&store, &sibling, &id, "post").await;
    let asset = store
        .catalog()
        .asset_blobs()
        .in_dataset(&live, &id.parse().unwrap())
        .await
        .unwrap();
    assert!(matches!(asset.presence, AssetPresence::NoDocument));
    age_claims(&raw, 30).await;
    tombstone(&store, &issuer(&store), &scope).await;

    let referenced: bool = sqlx::query_scalar(
        "SELECT referenced FROM public.asset_claim_liveness WHERE project_id = $1 AND sha256 = $2",
    )
    .bind(p1.as_str())
    .bind(sha256.as_bytes().as_slice())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert!(referenced);
    let pass = store.purge_deleted_datasets_once(opts(1)).await.unwrap();
    assert_eq!(pass.claims_deleted, 1);
    let catalog = store.catalog();
    let blobs = catalog.asset_blobs();
    assert!(blobs.by_sha1(&p1, &sha1).await.unwrap().is_none());
    assert!(blobs.by_sha1(&p2, &sha1).await.unwrap().is_some());
}
