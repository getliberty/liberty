//! The import's target dataset (Q9, `prepare_dataset`): created when
//! missing in a project that must exist, private unless a mode is named,
//! and an existing dataset's access mode never changed. Human review:
//! access control.

use liberty_core::{AclMode, DatasetScope};
use liberty_import::{Error, TargetAcl, TargetError, prepare_dataset};
use liberty_store::{DatasetOrigin, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::store;

#[sqlx::test(migrations = false)]
async fn dataset_is_created_project_must_exist(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect).await;
    let missing = prepare_dataset(
        &store,
        &scope("nope", "fresh"),
        TargetAcl::Unspecified,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(missing, Error::Target(TargetError::ProjectNotFound { .. })),
        "{missing}"
    );
    assert!(missing.to_string().contains("nope"), "{missing}");
    assert!(
        missing.to_string().contains("--acl-mode private"),
        "{missing}"
    );
    let created = prepare_dataset(&store, &scope("p1", "fresh"), TargetAcl::Unspecified, None)
        .await
        .unwrap();
    assert_eq!(created.origin, DatasetOrigin::Created);
    assert_eq!(created.handle.scope, scope("p1", "fresh"));
    let again = prepare_dataset(&store, &scope("p1", "fresh"), TargetAcl::Unspecified, None)
        .await
        .unwrap();
    assert_eq!(again.origin, DatasetOrigin::Existing);
}

/// A created dataset is private unless a mode is named (a migrated private
/// dataset must not become anonymously readable), and the report line says
/// which mode it got.
#[sqlx::test(migrations = false)]
async fn a_created_dataset_is_private_unless_a_mode_is_named(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let private = prepare_dataset(&store, &scope("p1", "quiet"), TargetAcl::Unspecified, None)
        .await
        .unwrap();
    assert_eq!(private.handle.acl_mode, AclMode::Private);
    assert_eq!(acl_of(&store, "quiet").await, AclMode::Private);
    assert_eq!(
        private.to_string(),
        "created dataset p1.quiet (access mode private)"
    );
    let public = prepare_dataset(
        &store,
        &scope("p1", "open"),
        TargetAcl::Explicit(AclMode::Public),
        None,
    )
    .await
    .unwrap();
    assert_eq!(public.origin, DatasetOrigin::Created);
    assert_eq!(acl_of(&store, "open").await, AclMode::Public);
}

/// An existing dataset keeps its mode: with no mode named the import goes
/// on and says so; a differing named mode is refused, the mode unchanged.
#[sqlx::test(migrations = false)]
async fn an_existing_datasets_mode_is_never_changed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let open = scope("p1", "open");
    let acl = TargetAcl::Explicit(AclMode::Public);
    prepare_dataset(&store, &open, acl, None).await.unwrap();
    let kept = prepare_dataset(&store, &open, TargetAcl::Unspecified, None)
        .await
        .unwrap();
    assert_eq!(kept.origin, DatasetOrigin::Existing);
    assert_eq!(kept.handle.acl_mode, AclMode::Public);
    assert!(
        kept.to_string()
            .starts_with("dataset p1.open exists (access mode public, unchanged"),
        "{kept}"
    );
    let same = prepare_dataset(&store, &open, acl, None).await.unwrap();
    assert_eq!(same.origin, DatasetOrigin::Existing);
    let refused = prepare_dataset(&store, &open, TargetAcl::Explicit(AclMode::Private), None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            Error::Target(TargetError::AclDiffers {
                existing: AclMode::Public,
                requested: AclMode::Private,
                ..
            })
        ),
        "{refused}"
    );
    let advice = refused.to_string();
    for step in ["next:", "leave out `--acl-mode`", "--dataset"] {
        assert!(advice.contains(step), "{advice}");
    }
    assert!(!advice.contains("management API"), "{advice}");
    assert_eq!(acl_of(&store, "open").await, AclMode::Public);
}

#[sqlx::test(migrations = false)]
async fn concurrent_creation_settles_on_one_mode(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect).await;
    let target = scope("p1", "racing");
    let (implicit, explicit) = tokio::join!(
        prepare_dataset(&store, &target, TargetAcl::Unspecified, None),
        prepare_dataset(&store, &target, TargetAcl::Explicit(AclMode::Public), None),
    );
    let implicit = implicit.unwrap();
    let expected = match implicit.origin {
        DatasetOrigin::Created => {
            assert!(matches!(
                explicit,
                Err(Error::Target(TargetError::AclDiffers {
                    existing: AclMode::Private,
                    requested: AclMode::Public,
                    ..
                }))
            ));
            AclMode::Private
        }
        DatasetOrigin::Existing => {
            let public = explicit.unwrap();
            assert_eq!(public.origin, DatasetOrigin::Created);
            assert_eq!(public.handle.acl_mode, AclMode::Public);
            AclMode::Public
        }
    };
    assert_eq!(implicit.handle.acl_mode, expected);
    assert_eq!(acl_of(&store, "racing").await, expected);
}

fn scope(project: &str, dataset: &str) -> DatasetScope {
    DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

/// The mode the catalog holds for `p1.<dataset>`, read afresh.
async fn acl_of(store: &Store, dataset: &str) -> AclMode {
    store.dataset(&scope("p1", dataset)).await.unwrap().acl_mode
}
