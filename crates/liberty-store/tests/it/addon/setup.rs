//! Addon datasets (`Catalog::addons`, `ManageCatalog::delete_dataset`; M5 Task C1).

use liberty_core::{AclMode, DatasetNameError, ProjectId};
use liberty_store::{AddonProfile, ManageCatalog, NewProject, ScopeGrants, StoreError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, scope, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn setup_creates_ds_comments_with_profile_and_addon_for(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addon = store
        .catalog()
        .addons()
        .setup(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();
    assert_eq!(addon.name.as_str(), "d1-comments");
    assert_eq!(addon.acl_mode, AclMode::Private);
    assert_eq!(addon.created_by, "u1");
    assert_eq!(addon.description, None);

    let resolved = store.dataset(&scope("p1", "d1-comments")).await.unwrap();
    assert_eq!(resolved.acl_mode, AclMode::Private);

    let p1: ProjectId = "p1".parse().unwrap();
    let listed = store.catalog().addons().list_datasets(&p1).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].dataset.name.as_str(), "d1");
    assert_eq!(listed[0].profile, None);
    assert_eq!(listed[0].addon_for, None);

    assert_eq!(listed[1].dataset.name.as_str(), "d1-comments");
    assert_eq!(listed[1].dataset.acl_mode, AclMode::Private);
    assert_eq!(listed[1].profile, Some(AddonProfile::Comments));
    assert_eq!(
        listed[1]
            .addon_for
            .as_ref()
            .map(liberty_core::DatasetName::as_str),
        Some("d1")
    );

    // Empty project vs missing project.
    let p_empty: ProjectId = "p2".parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            p_empty.clone(),
            "Empty",
        ))
        .await
        .unwrap();
    assert_eq!(
        store
            .catalog()
            .addons()
            .list_datasets(&p_empty)
            .await
            .unwrap(),
        []
    );
    assert!(matches!(
        store
            .catalog()
            .addons()
            .list_datasets(&"missing".parse().unwrap())
            .await,
        Err(StoreError::ProjectNotFound)
    ));
}

/// `ensure` is the idempotent setup: a repeat and the loser of a race both
/// get the addon the first call made.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn ensure_returns_the_existing_addon(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addons = store.catalog().addons();
    let first = addons
        .ensure(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();
    let again = addons
        .ensure(&parent, AddonProfile::Comments, "u2")
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(first.as_str(), "d1-comments");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn second_setup_is_addon_limit_exceeded(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addons = store.catalog().addons();
    addons
        .setup(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();

    // Sequential second setup -> AddonLimitExceeded.
    let second = addons.setup(&parent, AddonProfile::Comments, "u2").await;
    assert!(
        matches!(
            second,
            Err(StoreError::AddonLimitExceeded {
                parent: ref p,
                profile: AddonProfile::Comments,
            }) if p == &parent.scope
        ),
        "{second:?}"
    );

    // Concurrent race on a fresh parent -> exactly one Ok and one AddonLimitExceeded.
    let d2_scope = scope("p1", "d2");
    store
        .catalog()
        .create_dataset(&d2_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let d2 = store.dataset(&d2_scope).await.unwrap();
    let (a, b) = tokio::join!(
        addons.setup(&d2, AddonProfile::Comments, "u1"),
        addons.setup(&d2, AddonProfile::Comments, "u2"),
    );
    let (ok, err) = match (a, b) {
        (Ok(row), Err(e)) | (Err(e), Ok(row)) => (row, e),
        other => panic!("expected one Ok and one Err, got {other:?}"),
    };
    assert_eq!(ok.name.as_str(), "d2-comments");
    assert_eq!(ok.acl_mode, AclMode::Private);
    assert!(
        matches!(
            err,
            StoreError::AddonLimitExceeded {
                parent: ref p,
                profile: AddonProfile::Comments,
            } if p == &d2.scope
        ),
        "{err:?}"
    );

    // Pre-existing regular dataset with the target name -> DatasetExists.
    let d3_scope = scope("p1", "d3");
    let clash_scope = scope("p1", "d3-comments");
    store
        .catalog()
        .create_dataset(&d3_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    store
        .catalog()
        .create_dataset(&clash_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let d3 = store.dataset(&d3_scope).await.unwrap();
    let clash = addons.setup(&d3, AddonProfile::Comments, "u1").await;
    assert!(
        matches!(clash, Err(StoreError::DatasetExists(ref s)) if s == &clash_scope),
        "{clash:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn deleting_parent_deletes_addon(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;
    let addon_scope = scope("p1", "d1-comments");
    store
        .catalog()
        .addons()
        .setup(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();

    let issuer = store.manage().scope_issuer().unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let all = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    ManageCatalog::delete_dataset(&mut tx, &all, &parent.scope)
        .await
        .unwrap();
    tx.commit().await.unwrap();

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

    // Recreating the parent frees both names and allows a fresh addon setup.
    store
        .catalog()
        .create_dataset(&parent.scope, AclMode::Public, None, "u2")
        .await
        .unwrap();
    let recreated = store.dataset(&parent.scope).await.unwrap();
    assert_ne!(recreated.id, parent.id);
    let fresh_addon = store
        .catalog()
        .addons()
        .setup(&recreated, AddonProfile::Comments, "u2")
        .await
        .unwrap();
    assert_eq!(fresh_addon.name.as_str(), "d1-comments");
    assert_eq!(fresh_addon.acl_mode, AclMode::Private);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn addon_name_too_long_is_typed_error(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let parent = dataset(&store, AclMode::Public).await;

    // 60 chars + "-comments" (9 chars) = 69 > 64 -> InvalidAddonDatasetName(TooLong).
    let long_name = "a".repeat(60);
    let long_scope = scope("p1", &long_name);
    store
        .catalog()
        .create_dataset(&long_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let long_handle = store.dataset(&long_scope).await.unwrap();
    let too_long = store
        .catalog()
        .addons()
        .setup(&long_handle, AddonProfile::Comments, "u1")
        .await;
    assert!(
        matches!(
            too_long,
            Err(StoreError::InvalidAddonDatasetName {
                parent: ref p,
                reason: DatasetNameError::TooLong,
            }) if p == &long_scope
        ),
        "{too_long:?}"
    );

    // Refusing addon-on-addon: calling setup with an addon dataset as parent
    // fails with DatasetNotFound and creates no nested addon.
    store
        .catalog()
        .addons()
        .setup(&parent, AddonProfile::Comments, "u1")
        .await
        .unwrap();
    let addon_scope = scope("p1", "d1-comments");
    let addon_handle = store.dataset(&addon_scope).await.unwrap();
    let nested = store
        .catalog()
        .addons()
        .setup(&addon_handle, AddonProfile::Comments, "u1")
        .await;
    assert!(
        matches!(nested, Err(StoreError::DatasetNotFound(ref s)) if s == &addon_scope),
        "{nested:?}"
    );
    assert!(matches!(
        store.dataset(&scope("p1", "d1-comments-comments")).await,
        Err(StoreError::DatasetNotFound(_))
    ));
}
