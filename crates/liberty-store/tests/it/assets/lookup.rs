//! Asset lookup: a blob by SHA-1 and an asset in one dataset, both scoped
//! to the project's own claim (dataset and project isolation), unstored
//! blobs, the per-dataset asset access mode; and the fixtures the claim, GC
//! and plan tests share.

use liberty_core::{AclMode, AssetId, DatasetScope, ProjectId, Sha1Hex, Sha256Hex};
use liberty_store::{
    AssetAccess, AssetPresence, BlobClaim, DatasetHandle, NewBlob, NewProject, Store, StoreError,
};
use serde_json::value::RawValue;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{body, dataset, scope, source, store};

/// The default grace period and object-delete deadline.
pub(super) const GRACE: liberty_core::GcGrace = liberty_core::Limits::DEFAULT.assets.gc_grace;
pub(super) const DEADLINE: std::time::Duration =
    liberty_core::Limits::DEFAULT.assets.gc_delete_deadline;

/// Blob `n`'s digests (the catalog never hashes bytes, so any distinct
/// values do).
pub(super) fn digests(n: u8) -> (Sha256Hex, Sha1Hex) {
    (Sha256Hex::from_bytes([n; 32]), Sha1Hex::from_bytes([n; 20]))
}

/// A file blob (no probe) of 1234 bytes.
pub(super) fn file_blob<'a>(sha256: Sha256Hex, sha1: Sha1Hex) -> NewBlob<'a> {
    NewBlob {
        sha256,
        sha1,
        size: 1234,
        probe: None,
    }
}

/// Project `p1`, which `dataset` creates.
pub(super) fn p1() -> ProjectId {
    "p1".parse().unwrap()
}

/// Creates project `id` with dataset `d1`, `acl` (beside `p1`).
pub(super) async fn project_dataset(store: &Store, id: &str, acl: AclMode) -> DatasetHandle {
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            id.parse().unwrap(),
            id.to_owned(),
        ))
        .await
        .unwrap();
    let scope: DatasetScope = scope(id, "d1");
    store
        .catalog()
        .create_dataset(&scope, acl, None, "u1")
        .await
        .unwrap();
    store.dataset(&scope).await.unwrap()
}

/// What an upload does with blob `n` in `project`: claim, put (not
/// modelled), `mark_stored`.
pub(super) async fn upload(store: &Store, project: &ProjectId, n: u8) -> (Sha256Hex, Sha1Hex) {
    let (sha256, sha1) = digests(n);
    let blobs = store.catalog().asset_blobs();
    let claim = blobs
        .claim(project, &file_blob(sha256, sha1), DEADLINE)
        .await
        .unwrap();
    if claim == BlobClaim::New {
        blobs.mark_stored(project, &sha256).await.unwrap();
    }
    (sha256, sha1)
}

/// The image asset id of `sha1`.
pub(super) fn image_id(sha1: Sha1Hex) -> AssetId {
    format!("image-{sha1}-10x20-png").parse().unwrap()
}

/// Imports an image asset document for `sha1` into `ds`.
pub(super) async fn import_image(store: &Store, ds: &DatasetHandle, sha1: Sha1Hex) {
    let id = image_id(sha1);
    let doc = body(&format!(
        r#"{{"_id":"{id}","_type":"sanity.imageAsset","sha1hash":"{sha1}","mimeType":"image/png","originalFilename":"photo.png"}}"#
    ));
    store.import(ds, source(vec![doc]), "u1").await.unwrap();
}

/// Moves every claim `days` into the past.
pub(super) async fn age_claims(connect: &PgConnectOptions, days: i32) {
    let mut conn = sqlx::PgConnection::connect_with(connect).await.unwrap();
    sqlx::query("UPDATE asset_claims SET last_claimed = now() - make_interval(days => $1)")
        .bind(days)
        .execute(&mut conn)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lookup_by_sha1_returns_probe(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Public).await;
    let p2 = project_dataset(&store, "p2", AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = digests(1);
    let probe =
        RawValue::from_string(r#"{"format":"png","width":10,"height":20}"#.to_owned()).unwrap();
    let image = NewBlob {
        probe: Some(&probe),
        ..file_blob(sha256, sha1)
    };
    assert_eq!(
        blobs.claim(&p1(), &image, DEADLINE).await.unwrap(),
        BlobClaim::New
    );
    // Not stored yet: not visible.
    assert!(blobs.by_sha1(&p1(), &sha1).await.unwrap().is_none());
    blobs.mark_stored(&p1(), &sha256).await.unwrap();
    // A later claim with other header facts keeps the first probe.
    let other = RawValue::from_string(r#"{"format":"jpg"}"#.to_owned()).unwrap();
    let again = NewBlob {
        probe: Some(&other),
        ..image
    };
    assert_eq!(
        blobs.claim(&p1(), &again, DEADLINE).await.unwrap(),
        BlobClaim::Existing
    );

    let found = blobs.by_sha1(&p1(), &sha1).await.unwrap().unwrap();
    assert_eq!((found.sha256, found.sha1, found.size), (sha256, sha1, 1234));
    assert_eq!(found.probe.unwrap().get(), probe.get());
    assert!(blobs.by_sha1(&p1(), &digests(2).1).await.unwrap().is_none());
    // Another project never sees it without a claim of its own.
    assert!(
        blobs
            .by_sha1(&p2.scope.project, &sha1)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lookup_in_dataset_sees_only_its_own_documents(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let d1 = dataset(&store, AclMode::Private).await;
    let d2_scope = scope("p1", "d2");
    store
        .catalog()
        .create_dataset(&d2_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let d2 = store.dataset(&d2_scope).await.unwrap();
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = upload(&store, &p1(), 3).await;
    import_image(&store, &d2, sha1).await;
    let id = image_id(sha1);

    // d2 has the document: served, with d2's modes.
    let in_d2 = blobs.in_dataset(&d2.scope, &id).await.unwrap();
    assert_eq!(in_d2.dataset, d2);
    assert_eq!(in_d2.asset_access, AssetAccess::Public);
    let AssetPresence::Stored { blob, document } = in_d2.presence else {
        panic!("not stored: {:?}", in_d2.presence);
    };
    assert_eq!(blob.sha256, sha256);
    assert_eq!(document.original_filename.as_deref(), Some("photo.png"));
    assert_eq!(document.mime_type.as_deref(), Some("image/png"));

    // d1 stored nothing: the blob of another dataset is not found.
    let in_d1 = blobs.in_dataset(&d1.scope, &id).await.unwrap();
    assert_eq!(in_d1.dataset.acl_mode, AclMode::Private);
    assert!(matches!(in_d1.presence, AssetPresence::NoDocument));

    // A document without a blob row.
    let (_, orphan) = digests(4);
    import_image(&store, &d1, orphan).await;
    let no_blob = blobs
        .in_dataset(&d1.scope, &image_id(orphan))
        .await
        .unwrap();
    assert!(matches!(no_blob.presence, AssetPresence::NoBlob));

    let missing = scope("p1", "nope");
    assert!(matches!(
        blobs.in_dataset(&missing, &id).await,
        Err(StoreError::DatasetNotFound(s)) if s == missing
    ));
    assert!(matches!(
        blobs.in_dataset(&scope("p404", "d1"), &id).await,
        Err(StoreError::ProjectNotFound)
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_claimed_blob_without_its_bytes_is_not_served(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let blobs = store.catalog().asset_blobs();
    let (sha256, sha1) = digests(1);
    blobs
        .claim(&p1(), &file_blob(sha256, sha1), DEADLINE)
        .await
        .unwrap();
    import_image(&store, &ds, sha1).await;
    let pending = blobs.in_dataset(&ds.scope, &image_id(sha1)).await.unwrap();
    assert!(matches!(pending.presence, AssetPresence::NoBlob));
    blobs.mark_stored(&p1(), &sha256).await.unwrap();
    let stored = blobs.in_dataset(&ds.scope, &image_id(sha1)).await.unwrap();
    assert!(matches!(stored.presence, AssetPresence::Stored { .. }));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_cannot_serve_another_projects_bytes_by_their_sha1(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    dataset(&store, AclMode::Private).await;
    let other = project_dataset(&store, "p2", AclMode::Public).await;
    let p2 = other.scope.project.clone();
    // p1 uploads the bytes; p2 only knows their SHA-1 and writes a
    // document naming it.
    let (_, sha1) = upload(&store, &p1(), 7).await;
    import_image(&store, &other, sha1).await;
    let blobs = store.catalog().asset_blobs();
    let forged = blobs
        .in_dataset(&other.scope, &image_id(sha1))
        .await
        .unwrap();
    assert!(
        matches!(forged.presence, AssetPresence::NoBlob),
        "{forged:?}"
    );
    assert!(blobs.by_sha1(&p2, &sha1).await.unwrap().is_none());

    // Uploading the bytes is the only way in; they stay stored once.
    assert_eq!(upload(&store, &p2, 7).await.1, sha1);
    let uploaded = blobs
        .in_dataset(&other.scope, &image_id(sha1))
        .await
        .unwrap();
    assert!(matches!(uploaded.presence, AssetPresence::Stored { .. }));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn asset_access_defaults_to_public_and_is_never_cached(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let catalog = store.catalog();
    assert_eq!(
        catalog.asset_access(&ds.scope).await.unwrap(),
        AssetAccess::Public
    );
    catalog
        .set_asset_access(&ds.scope, AssetAccess::Private)
        .await
        .unwrap();
    assert_eq!(
        catalog.asset_access(&ds.scope).await.unwrap(),
        AssetAccess::Private
    );
    let lookup = catalog
        .asset_blobs()
        .in_dataset(&ds.scope, &image_id(digests(5).1))
        .await
        .unwrap();
    assert_eq!(lookup.asset_access, AssetAccess::Private);

    let missing = scope("p1", "nope");
    assert!(matches!(
        catalog
            .set_asset_access(&missing, AssetAccess::Public)
            .await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        catalog.asset_access(&missing).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        catalog.asset_access(&scope("p404", "d1")).await,
        Err(StoreError::ProjectNotFound)
    ));
}
