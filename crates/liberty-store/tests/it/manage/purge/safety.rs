//! Safety invariants: dataset name reuse after purge, zero ghost inheritance
//! and recreated live dataset isolation before purge, and concurrent multi-node
//! purge draining.

use liberty_core::{AclMode, DatasetScope, GraphqlTag};
use liberty_store::{
    AddonProfile, FetchRequest, Fetched, ManageCatalog, NewDataset, ReadAccess, RequestedId, Store,
};
use serde_json::value::RawValue;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::tenancy::{instance, issuer};
use super::harness::{
    commit_create, count_for_dataset, dataset_id_of, import_image, insert_webhook, opts,
    setup_project_and_dataset, tombstone, upload_blob,
};
use crate::fixture::{scope, store};

async fn fetch_found_ids(store: &Store, ds_scope: &DatasetScope, ids: &[&str]) -> Vec<String> {
    let fetched = store
        .fetch_in(
            ds_scope,
            &FetchRequest {
                ids: ids.iter().map(|id| RequestedId::parse(id)).collect(),
                include_all_versions: false,
            },
            |_| ReadAccess::All,
        )
        .await
        .unwrap();
    fetched
        .into_iter()
        .filter_map(|f| match f {
            Fetched::Found { id, .. } => Some(id.to_string()),
            Fetched::Omitted { .. } => None,
        })
        .collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn name_reusable_after_purge(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let (_, d1_scope, d1) = setup_project_and_dataset(&store, "p1", "d1").await;
    commit_create(&store, &d1, "old-doc", "Old").await;

    tombstone(&store, &issuer, &d1_scope).await;
    loop {
        let report = store.purge_deleted_datasets_once(opts(10)).await.unwrap();
        if !report.more_work {
            break;
        }
    }

    store
        .catalog()
        .create_dataset(&d1_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let fresh = store.dataset(&d1_scope).await.unwrap();
    commit_create(&store, &fresh, "fresh-doc", "Fresh").await;

    assert_eq!(
        fetch_found_ids(&store, &d1_scope, &["old-doc", "fresh-doc"]).await,
        ["fresh-doc"]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_of_old_tombstone_never_harms_recreated_dataset_of_same_name(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let (p1, d1_scope, old_d1) = setup_project_and_dataset(&store, "p1", "d1").await;
    let old_id = dataset_id_of(&raw, "p1", "d1").await;
    commit_create(&store, &old_d1, "old-doc", "Old").await;

    let (shared_sha256, shared_sha1) = upload_blob(&store, &p1, 10).await;
    import_image(&store, &old_d1, shared_sha1).await;

    let default_tag: GraphqlTag = "default".parse().unwrap();
    let legacy_tag: GraphqlTag = "legacy".parse().unwrap();
    let v2_tag: GraphqlTag = "v2".parse().unwrap();
    let old_spec = RawValue::from_string(r#"{"version":"old"}"#.to_owned()).unwrap();
    let new_spec = RawValue::from_string(r#"{"version":"new"}"#.to_owned()).unwrap();

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::deploy_graphql_api(
        &mut tx,
        &all,
        &d1_scope,
        &default_tag,
        "gen3",
        false,
        &old_spec,
    )
    .await
    .unwrap();
    ManageCatalog::deploy_graphql_api(
        &mut tx,
        &all,
        &d1_scope,
        &legacy_tag,
        "gen3",
        false,
        &old_spec,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    insert_webhook(&raw, "wh-old", "p1", "d1").await;

    // Immediately tombstone -> recreate -> deploy with ZERO backdating.
    tombstone(&store, &issuer, &d1_scope).await;
    store
        .catalog()
        .create_dataset(&d1_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let new_d1 = store.dataset(&d1_scope).await.unwrap();
    let new_id = dataset_id_of(&raw, "p1", "d1").await;
    assert_ne!(old_id, new_id);

    commit_create(&store, &new_d1, "new-doc", "New").await;
    import_image(&store, &new_d1, shared_sha1).await;
    let (new_blob_sha256, _) = upload_blob(&store, &p1, 11).await;

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::deploy_graphql_api(
        &mut tx,
        &all,
        &d1_scope,
        &default_tag,
        "gen3",
        true,
        &new_spec,
    )
    .await
    .unwrap();
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1_scope, &v2_tag, "gen3", false, &new_spec)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    insert_webhook(&raw, "wh-new", "p1", "d1").await;

    let mut removed = 0_u64;
    loop {
        let report = store.purge_deleted_datasets_once(opts(2)).await.unwrap();
        removed += report.datasets_removed;
        if !report.more_work {
            break;
        }
    }
    assert_eq!(removed, 1);

    assert_eq!(count_for_dataset(&raw, "datasets", old_id).await, 0);
    assert_eq!(count_for_dataset(&raw, "documents", old_id).await, 0);
    assert_eq!(count_for_dataset(&raw, "datasets", new_id).await, 1);
    assert_eq!(
        fetch_found_ids(&store, &d1_scope, &["new-doc", "old-doc"]).await,
        ["new-doc"]
    );

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let default_api = ManageCatalog::graphql_api(&mut tx, &all, &d1_scope, &default_tag)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(default_api.spec.get(), r#"{"version":"new"}"#);
    assert!(default_api.api.playground_enabled);
    let v2_api = ManageCatalog::graphql_api(&mut tx, &all, &d1_scope, &v2_tag)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v2_api.spec.get(), r#"{"version":"new"}"#);
    assert!(matches!(
        ManageCatalog::graphql_api(&mut tx, &all, &d1_scope, &legacy_tag).await,
        Ok(None)
    ));

    let hooks: Vec<String> = sqlx::query_scalar(
        "SELECT webhook_id FROM webhooks WHERE project_id = 'p1' ORDER BY webhook_id",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    assert_eq!(hooks, ["wh-new"]);

    for sha256 in [shared_sha256, new_blob_sha256] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM asset_claims WHERE project_id = 'p1' AND sha256 = $1",
        )
        .bind(sha256.as_bytes().as_slice())
        .fetch_one(&raw)
        .await
        .unwrap();
        assert_eq!(count, 1);
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn recreated_dataset_inherits_no_ghost_graphql_api_or_webhook(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let (p1, d1_scope, d1_handle) = setup_project_and_dataset(&store, "p1", "d1").await;
    let addon_row = store
        .catalog()
        .addons()
        .setup(&d1_handle, AddonProfile::Comments, "u1")
        .await
        .unwrap();
    let addon_scope = scope("p1", addon_row.name.as_str());

    let tag: GraphqlTag = "default".parse().unwrap();
    let spec = RawValue::from_string(r#"{"ghost":true}"#.to_owned()).unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1_scope, &tag, "gen3", false, &spec)
        .await
        .unwrap();
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &addon_scope, &tag, "gen3", false, &spec)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    insert_webhook(&raw, "wh-d1", "p1", "d1").await;
    insert_webhook(&raw, "wh-addon", "p1", addon_row.name.as_str()).await;
    insert_webhook(&raw, "wh-star", "p1", "*").await;

    // Delete `d1` and IMMEDIATELY recreate `d1` WITHOUT redeploying (even in
    // the exact same transaction with identical `now()`): zero ghost GraphQL
    // APIs or webhooks may survive on `d1` or its tombstoned addon.
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::delete_dataset(&mut tx, &all, &d1_scope)
        .await
        .unwrap();
    ManageCatalog::create_dataset(
        &mut tx,
        &all,
        &NewDataset::new(&d1_scope, AclMode::Public, "u1"),
    )
    .await
    .unwrap();
    let listed = ManageCatalog::graphql_apis(&mut tx, &all, &p1)
        .await
        .unwrap();
    assert_eq!(listed.len(), 0, "ghost GraphQL APIs leaked: {listed:?}");
    tx.commit().await.unwrap();

    let hooks: Vec<String> = sqlx::query_scalar(
        "SELECT webhook_id FROM webhooks WHERE project_id = 'p1' ORDER BY webhook_id",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    assert_eq!(hooks, ["wh-star"]);
}
