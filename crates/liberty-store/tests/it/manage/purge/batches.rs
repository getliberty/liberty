//! Bounded batch purging, immediate tombstone unreadability, and crash resume.

use liberty_core::{EvaluationMemory, GraphqlTag, Perspective, Sha256Hex};
use liberty_store::{
    FetchRequest, ManageCatalog, PurgeReport, ReadAccess, RequestedId, StoreError,
};
use serde_json::value::RawValue;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::tenancy::{instance, issuer};
use super::harness::{
    age_claims, commit_create, count_for_dataset, dataset_id_of, import_image, insert_webhook,
    opts, setup_project_and_dataset, tombstone, upload_blob,
};
use crate::fixture::store;

async fn assert_claim_and_blob(
    raw: &PgPool,
    project: &str,
    sha256: Sha256Hex,
    expected_claims: i64,
    expect_deleting: bool,
) {
    let claim_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM asset_claims WHERE project_id = $1 AND sha256 = $2",
    )
    .bind(project)
    .bind(sha256.as_bytes().as_slice())
    .fetch_one(raw)
    .await
    .unwrap();
    assert_eq!(claim_count, expected_claims);
    let (stored_at_null, deleting_set): (bool, bool) = sqlx::query_as(
        "SELECT stored_at IS NULL, deleting_since IS NOT NULL FROM asset_blobs WHERE sha256 = $1",
    )
    .bind(sha256.as_bytes().as_slice())
    .fetch_one(raw)
    .await
    .unwrap();
    assert_eq!(
        (stored_at_null, deleting_set),
        (expect_deleting, expect_deleting)
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn deleted_dataset_unreadable_immediately(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let (p1, d1_scope, d1) = setup_project_and_dataset(&store, "p1", "d1").await;
    commit_create(&store, &d1, "doc-1", "Hello").await;

    let tag: GraphqlTag = "default".parse().unwrap();
    let spec = RawValue::from_string("{}".to_owned()).unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1_scope, &tag, "gen3", false, &spec)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    tombstone(&store, &issuer, &d1_scope).await;

    assert!(matches!(
        store.dataset(&d1_scope).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    let req = FetchRequest {
        ids: vec![RequestedId::parse("doc-1")],
        include_all_versions: false,
    };
    assert!(matches!(
        store.fetch_in(&d1_scope, &req, |_| ReadAccess::All).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        store
            .open_source(
                &d1_scope,
                &Perspective::Raw,
                EvaluationMemory::split(64 << 20),
                |_| ReadAccess::All,
            )
            .await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert_eq!(store.catalog().datasets(&p1).await.unwrap().len(), 0);
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    assert!(matches!(
        ManageCatalog::graphql_api(&mut tx, &all, &d1_scope, &tag).await,
        Err(StoreError::DatasetNotFound(_))
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_removes_documents_log_and_asset_claims_in_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let (p1, d1_scope, d1) = setup_project_and_dataset(&store, "p1", "d1").await;
    let (_, d2_scope, d2) = setup_project_and_dataset(&store, "p1", "d2").await;
    let (p2, _, p2_d1) = setup_project_and_dataset(&store, "p2", "d1").await;
    let d1_id = dataset_id_of(&raw, "p1", "d1").await;

    for i in 1..=5 {
        commit_create(&store, &d1, &format!("doc-{i}"), &format!("Title {i}")).await;
    }
    seed_side_tables(&raw, d1_id).await;

    let mut exclusive_blobs = Vec::new();
    for n in 1..=3 {
        let (sha256, sha1) = upload_blob(&store, &p1, n).await;
        import_image(&store, &d1, sha1).await;
        exclusive_blobs.push(sha256);
    }
    let (shared_d2_sha256, shared_d2_sha1) = upload_blob(&store, &p1, 4).await;
    import_image(&store, &d1, shared_d2_sha1).await;
    import_image(&store, &d2, shared_d2_sha1).await;

    let (shared_p2_sha256, shared_p2_sha1) = upload_blob(&store, &p1, 5).await;
    upload_blob(&store, &p2, 5).await;
    import_image(&store, &d1, shared_p2_sha1).await;
    import_image(&store, &p2_d1, shared_p2_sha1).await;
    // Sibling live dataset `d2` exists in `p1`, so age claims past `gc_grace`
    // to exercise Phase 1 batch release under the grace window.
    age_claims(&raw, 30).await;

    let tag: GraphqlTag = "default".parse().unwrap();
    let spec = RawValue::from_string("{}".to_owned()).unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1_scope, &tag, "gen3", false, &spec)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    insert_webhook(&raw, "wh-d1", "p1", "d1").await;
    insert_webhook(&raw, "wh-all", "p1", "*").await;

    tombstone(&store, &issuer, &d1_scope).await;

    let mut passes = Vec::new();
    for _ in 0..50 {
        let report = store.purge_deleted_datasets_once(opts(2)).await.unwrap();
        passes.push(report);
        if !report.more_work {
            break;
        }
    }
    assert!(
        passes.len() >= 4,
        "expected multiple passes, got {passes:?}"
    );
    assert_eq!(passes.iter().map(|r| r.claims_deleted).sum::<u64>(), 4);
    assert!(passes.iter().map(|r| r.rows_deleted).sum::<u64>() > 0);
    assert_eq!(passes.iter().map(|r| r.datasets_removed).sum::<u64>(), 1);
    assert!(passes.iter().all(|r| r.claims_deleted <= 2));
    assert_eq!(passes.last().unwrap().datasets_removed, 1);
    assert!(!passes.last().unwrap().more_work);

    assert_dataset_tables_empty(&raw, d1_id).await;
    for sha256 in exclusive_blobs {
        assert_claim_and_blob(&raw, "p1", sha256, 0, true).await;
    }
    assert_claim_and_blob(&raw, "p1", shared_d2_sha256, 1, false).await;
    assert_claim_and_blob(&raw, "p1", shared_p2_sha256, 0, false).await;
    assert_claim_and_blob(&raw, "p2", shared_p2_sha256, 1, false).await;

    let gql_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM graphql_apis WHERE project_id = 'p1' AND dataset_name = 'd1'",
    )
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(gql_count, 0);
    let hooks: Vec<String> = sqlx::query_scalar(
        "SELECT webhook_id FROM webhooks WHERE project_id = 'p1' ORDER BY webhook_id",
    )
    .fetch_all(&raw)
    .await
    .unwrap();
    assert_eq!(hooks, ["wh-all"]);
    assert!(store.dataset(&d2_scope).await.is_ok());
    assert_eq!(
        store.purge_deleted_datasets_once(opts(2)).await.unwrap(),
        PurgeReport::default()
    );
}

async fn seed_side_tables(raw: &PgPool, ds_id: i32) {
    sqlx::query(
        "INSERT INTO history_snapshots (dataset_id, doc_id, seq, txn_id, body)
         VALUES ($1, 'doc-1', 1, 'tx-snap-1', '{}'),
                ($1, 'doc-2', 2, 'tx-snap-2', '{}'),
                ($1, 'doc-3', 3, 'tx-snap-3', '{}')",
    )
    .bind(ds_id)
    .execute(raw)
    .await
    .unwrap();
    sqlx::query("INSERT INTO history_retention (dataset_id, pruned_through_seq) VALUES ($1, 1)")
        .bind(ds_id)
        .execute(raw)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dataset_history (dataset_id, retention) VALUES ($1, interval '7 days')",
    )
    .bind(ds_id)
    .execute(raw)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev)
         VALUES ($1, 'r1', now() + interval '1 hour', 'u1', 'rev-1')",
    )
    .bind(ds_id)
    .execute(raw)
    .await
    .unwrap();
}

async fn assert_dataset_tables_empty(raw: &PgPool, ds_id: i32) {
    for table in [
        "documents",
        "txn_log",
        "txn_index",
        "txn_seq",
        "txn_docs",
        "txn_pending",
        "history_snapshots",
        "history_retention",
        "release_schedules",
        "dataset_history",
        "datasets",
    ] {
        assert_eq!(
            count_for_dataset(raw, table, ds_id).await,
            0,
            "{table} still has rows for purged dataset {ds_id}"
        );
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn purge_resumes_after_crash(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store1 = store(pool, &connect);
    let issuer = issuer(&store1);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();

    let (p1, d1_scope, d1) = setup_project_and_dataset(&store1, "p1", "d1").await;
    let d1_id = dataset_id_of(&raw, "p1", "d1").await;
    for i in 1..=5 {
        commit_create(&store1, &d1, &format!("doc-{i}"), &format!("T{i}")).await;
    }
    for n in 1..=3 {
        let (_, sha1) = upload_blob(&store1, &p1, n).await;
        import_image(&store1, &d1, sha1).await;
    }
    tombstone(&store1, &issuer, &d1_scope).await;

    let first = store1.purge_deleted_datasets_once(opts(2)).await.unwrap();
    assert_eq!(first.datasets_removed, 0);
    assert!(first.more_work);
    assert_eq!(first.claims_deleted, 2);
    drop(store1);

    assert_eq!(count_for_dataset(&raw, "datasets", d1_id).await, 1);

    let store2 = store(PgPoolOptions::new().max_connections(5), &connect);
    let (mut removed, mut remaining_claims) = (0_u64, 0_u64);
    for _ in 0..50 {
        let report = store2.purge_deleted_datasets_once(opts(2)).await.unwrap();
        removed += report.datasets_removed;
        remaining_claims += report.claims_deleted;
        if !report.more_work {
            break;
        }
    }
    assert_eq!((remaining_claims, removed), (1, 1));
    assert_eq!(count_for_dataset(&raw, "datasets", d1_id).await, 0);
    assert_eq!(count_for_dataset(&raw, "documents", d1_id).await, 0);
}
