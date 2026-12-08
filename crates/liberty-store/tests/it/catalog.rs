//! Catalog: projects, datasets (resolution is never cached), key-value.

mod embeddings;

use liberty_core::AclMode;
use liberty_store::{
    AssetAccess, DEFAULT_ORGANIZATION, FetchRequest, NewProject, ReadAccess, RequestedId,
    SettingEntries, StoreError,
};
use serde_json::value::RawValue;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, scope, store};

pub(super) fn project(id: &str, name: &str) -> NewProject {
    NewProject {
        id: id.parse().unwrap(),
        organization: DEFAULT_ORGANIZATION.clone(),
        display_name: name.to_owned(),
        features: vec!["f1".to_owned()],
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn upsert_project_is_idempotent_and_updates(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let catalog = store.catalog();
    catalog.upsert_project(&project("p2", "Two")).await.unwrap();
    catalog.upsert_project(&project("p1", "One")).await.unwrap();
    catalog.upsert_project(&project("p1", "Uno")).await.unwrap();
    let ids = [
        "p1".parse().unwrap(),
        "p2".parse().unwrap(),
        "p9".parse().unwrap(),
    ];
    let listed: Vec<(String, String)> = catalog
        .projects_in(&ids)
        .await
        .unwrap()
        .into_iter()
        .map(|p| (p.id.to_string(), p.display_name))
        .collect();
    assert_eq!(
        listed,
        [("p1".into(), "Uno".into()), ("p2".into(), "Two".into())]
    );
    let one = catalog.project(&"p1".parse().unwrap()).await.unwrap();
    assert_eq!(one.features, ["f1"]);
    assert!(matches!(
        catalog.project(&"nope".parse().unwrap()).await,
        Err(StoreError::ProjectNotFound)
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn dataset_lookup_sees_acl_changes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    assert_eq!(handle.acl_mode, AclMode::Public);
    // Switched to private behind the store's back: the next lookup sees it
    // (no cached copy keeps the dataset public).
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("UPDATE datasets SET acl_mode = 'private'")
        .execute(&mut conn)
        .await
        .unwrap();
    let again = store.dataset(&handle.scope).await.unwrap();
    assert_eq!((again.id, again.acl_mode), (handle.id, AclMode::Private));
    let missing = scope("p1", "other");
    assert!(matches!(
        store.dataset(&missing).await,
        Err(StoreError::DatasetNotFound(s)) if s == missing
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn deleted_datasets_never_resolve_by_name(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let deleted = dataset(&store, AclMode::Private).await;
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("UPDATE datasets SET deleted_at = now()")
        .execute(&mut conn)
        .await
        .unwrap();
    let d1 = deleted.scope.clone();
    let not_found = |result: &Result<(), StoreError>| match result {
        Err(StoreError::DatasetNotFound(scope)) => *scope == d1,
        _ => false,
    };
    assert!(not_found(&store.dataset(&d1).await.map(|_| ())));
    let request = FetchRequest {
        ids: vec![RequestedId::parse("a")],
        include_all_versions: false,
    };
    let fetched = store.fetch_in(&d1, &request, |_| ReadAccess::All).await;
    assert!(not_found(&fetched.map(|_| ())));
    assert!(not_found(
        &store.catalog().asset_access(&d1).await.map(|_| ())
    ));
    let set = store
        .catalog()
        .set_asset_access(&d1, AssetAccess::Private)
        .await;
    assert!(not_found(&set));
    let project = d1.project.clone();
    assert_eq!(store.catalog().datasets(&project).await.unwrap(), []);

    // The name is free again, and resolves to the live dataset only.
    store
        .catalog()
        .create_dataset(&d1, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let live = store.dataset(&d1).await.unwrap();
    assert_ne!(live.id, deleted.id);
    assert_eq!(live.acl_mode, AclMode::Public);
    let listed = store.catalog().datasets(&project).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].acl_mode, AclMode::Public);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn create_dataset_rejects_duplicate(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    let catalog = store.catalog();
    assert!(matches!(
        catalog.create_dataset(&handle.scope, AclMode::Private, None, "u2").await,
        Err(StoreError::DatasetExists(s)) if s == handle.scope
    ));
    assert!(matches!(
        catalog
            .create_dataset(&scope("nope", "d1"), AclMode::Public, None, "u1")
            .await,
        Err(StoreError::ProjectNotFound)
    ));
    let created = catalog
        .create_dataset(&scope("p1", "a0"), AclMode::Custom, Some("first"), "u3")
        .await
        .unwrap();
    assert_eq!(
        (created.acl_mode, created.description.as_deref()),
        (AclMode::Custom, Some("first"))
    );
    let names: Vec<String> = catalog
        .datasets(&"p1".parse().unwrap())
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.name.to_string())
        .collect();
    assert_eq!(names, ["a0", "d1"]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn datasets_distinguish_empty_project_from_missing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let catalog = store.catalog();
    catalog.upsert_project(&project("p1", "One")).await.unwrap();
    assert_eq!(catalog.datasets(&"p1".parse().unwrap()).await.unwrap(), []);
    assert!(matches!(
        catalog.datasets(&"p9".parse().unwrap()).await,
        Err(StoreError::ProjectNotFound)
    ));
}

fn raw(text: &str) -> Box<RawValue> {
    RawValue::from_string(text.to_owned()).unwrap()
}

/// A write of `pairs` (keys distinct).
fn entries(pairs: &[(&str, &str)]) -> SettingEntries {
    SettingEntries::new(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), raw(value)))
            .collect(),
    )
    .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn keyvalue_put_then_get_returns_null_for_missing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let kv = store.catalog().keyvalue();
    let echo = kv
        .put("u1", entries(&[("b", r#"{"z":2,"a":[3]}"#), ("a", "true")]))
        .await
        .unwrap();
    let echoed: Vec<(&str, &str)> = echo
        .iter()
        .map(|e| (e.key.as_str(), e.value.as_ref().unwrap().get()))
        .collect();
    assert_eq!(echoed, [("b", r#"{"z":2,"a":[3]}"#), ("a", "true")]);
    kv.put("u2", entries(&[("a", "1")])).await.unwrap();

    let keys = ["missing", "b", "a"].map(str::to_owned);
    let got: Vec<(String, Option<String>)> = kv
        .get("u1", &keys)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.key, e.value.map(|v| v.get().to_owned())))
        .collect();
    assert_eq!(
        got,
        [
            ("missing".into(), None),
            // Stored as `json`: key order and spacing as written.
            ("b".into(), Some(r#"{"z":2,"a":[3]}"#.into())),
            ("a".into(), Some("true".into())),
        ]
    );
    // Upsert replaces.
    kv.put("u1", entries(&[("a", "false")])).await.unwrap();
    let a = kv.get("u1", &["a".to_owned()]).await.unwrap();
    assert_eq!(a[0].value.as_ref().unwrap().get(), "false");
}
